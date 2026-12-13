"""Convert ZigZag's PES1 to EMB through Wilcom e4.2H on an SSH-connected PC."""

import argparse
import base64
import io
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import zlib


CFB_MAGIC = bytes.fromhex("d0cf11e0a1b11ae1")


def signed(value, bits):
    lower = value & ((1 << bits) - 1)
    return lower - (1 << bits) if lower & (1 << (bits - 1)) else lower


def pec_start(data):
    if data.startswith(b"#PEC0001"):
        return 8 + 528
    if not data.startswith(b"#PES"):
        raise ValueError("expected a PES or PEC file")
    return struct.unpack_from("<I", data, 8)[0] + 528


def commands(data, index):
    x = y = 0
    while index < len(data):
        start = index
        if data[index] == 0xFF:
            yield "END", (x, y), start, index + 1
            return
        if data[index:index + 2] == b"\xfe\xb0":
            index += 3
            yield "COLOR", (x, y), start, index
            continue
        coords = []
        flags = 0
        for _ in range(2):
            if data[index] & 0x80:
                flags |= data[index] & 0x30
                coords.append(signed(int.from_bytes(data[index:index + 2], "big"), 12))
                index += 2
            else:
                coords.append(signed(data[index], 7))
                index += 1
        if flags & 0x20:
            yield "TRIM", (x, y), start, index
        x += coords[0]
        y += coords[1]
        yield "JUMP" if flags else "STITCH", (x, y), start, index
    raise ValueError("missing PEC end record")


def check_source(data):
    start = pec_start(data)
    box = data[start:start + 4]
    if (
        not data.startswith(b"#PES0001")
        or len(box) != 4
        or (box[0] & 0xF0, box[2] & 0xF0) != (0x90, 0x90)
    ):
        raise ValueError("expected a current ZigZag PES1 export with its design box")
    stitch_signature(data)


def check_stored_minimum(emb, olefile):
    """Check that the native writer saved the e4.2H 0.3 mm machine preset."""
    with olefile.OleFileIO(io.BytesIO(emb)) as container:
        contents = container.openstream("Contents").read()
        settings = zlib.decompress(contents[4:])
        if len(settings) != int.from_bytes(contents[:4], "little"):
            raise ValueError("Wilcom Contents stream has an inconsistent length")
        prefix = bytes.fromhex("030001000000")
        suffix = bytes.fromhex("280800000000")
        minimum = prefix + struct.pack("<d", 0.3) + suffix
        if settings.count(minimum) != 1:
            raise ValueError("Wilcom did not save the expected 0.3 mm minimum stitch setting")


def coalesce_jump(points):
    route = []
    for point in points:
        if route and route[-1] == point:
            continue
        route.append(point)
        if len(route) >= 3:
            a, b, c = route[-3:]
            u = (b[0] - a[0], b[1] - a[1])
            v = (c[0] - b[0], c[1] - b[1])
            if u[0] * v[1] == u[1] * v[0] and u[0] * v[0] + u[1] * v[1] >= 0:
                del route[-2]
    if len(route) > 2 and route[0] != route[-1]:
        start, end = route[0], route[-1]
        dx, dy = end[0] - start[0], end[1] - start[1]
        forward = 0
        for x, y in route[1:]:
            x, y = x - start[0], y - start[1]
            projection = dx * x + dy * y
            # Check every subdivision against the same straight jump and its rounding grid.
            if projection < forward or 2 * abs(dx * y - dy * x) > abs(dx) + abs(dy):
                break
            forward = projection
        else:
            return start, end
    return tuple(route)


def stitch_signature(data):
    """Use the first landing as origin and retain internal travel geometry."""
    records = list(commands(data, pec_start(data)))
    start = next((i for i, row in enumerate(records) if row[0] == "STITCH"), None)
    if start is None:
        raise ValueError("the PES contains no needle points")
    origin_x, origin_y = records[start][1]
    needles, transitions, travel, transition = [], [], [], []
    anchor = (0, 0)
    for operation, (x, y), _, _ in records[start:]:
        point = (x - origin_x, y - origin_y)
        if operation == "JUMP":
            if not travel:
                travel.append(anchor)
            travel.append(point)
        elif operation == "TRIM":
            # Split PEC jumps can repeat the cut flag for the same transition.
            if not travel and (not transition or transition[-1][0] != "TRIM"):
                transition.append(("TRIM", point))
        else:
            route = coalesce_jump(travel)
            if len(route) > 1:
                transition.append(("JUMP", route))
            travel.clear()
            if operation == "COLOR":
                transition.append(("COLOR", point))
            elif operation == "STITCH":
                needles.append(point)
                transitions.append(tuple(transition))
                transition.clear()
            else:
                transitions.append(tuple(transition))
        anchor = point
    return needles, transitions


def shift_point(point, shift):
    return point[0] + shift[0], point[1] + shift[1]


def compare_transitions(source, readback):
    expected_points, expected_events = source
    return_points, return_events = readback
    expected = [(i, events) for i, events in enumerate(expected_events) if events]
    actual = [(i, events) for i, events in enumerate(return_events) if events]
    if len(expected) != len(actual):
        raise ValueError(f"Wilcom PES has {len(actual)} transitions, expected {len(expected)}")
    if not expected:
        return 0

    expected_anchor = expected_points[expected[0][0] - 1]
    actual_anchor = return_points[actual[0][0] - 1]
    shift = (expected_anchor[0] - actual_anchor[0], expected_anchor[1] - actual_anchor[1])
    boundaries = [(0, 0)]
    for n, ((i, wanted), (j, got)) in enumerate(zip(expected, actual), start=1):
        shifted = tuple(
            (op, tuple(shift_point(point, shift) for point in value) if op == "JUMP" else shift_point(value, shift))
            for op, value in got
        )
        if wanted != shifted:
            raise ValueError(f"Wilcom PES changed jump, trim or color transition {n}")
        boundaries.append((i, j))
    boundaries.append((len(expected_points), len(return_points)))
    for (a, b), (c, d) in zip(boundaries, boundaries[1:]):
        expected_run = expected_points[a:c]
        actual_run = [shift_point(point, shift) for point in return_points[b:d]]
        # Wilcom's PES writer can omit the first needle at a run start.
        # PEC is checked separately for every needle, including these starts.
        if actual_run != expected_run and actual_run != expected_run[1:]:
            raise ValueError("Wilcom PES moved a control transition to a different run")
    return len(expected)


def require_match(source, pes, pec, read_pes, read_pec):
    original = stitch_signature(source)
    needles, _ = stitch_signature(pec)
    if needles != original[0]:
        difference = (i for i, pair in enumerate(zip(original[0], needles)) if pair[0] != pair[1])
        index = next(difference, min(len(original[0]), len(needles)))
        raise ValueError(f"Wilcom PEC differs at needle {index + 1} (source {len(original[0])}, readback {len(needles)})")
    colors = [thread.color & 0xFFFFFF for thread in read_pes(io.BytesIO(source)).threadlist]
    returned_colors = [thread.color & 0xFFFFFF for thread in read_pec(io.BytesIO(pec)).threadlist]
    if colors != returned_colors:
        raise ValueError(f"Wilcom PEC changed the thread palette from {colors} to {returned_colors}")
    transitions = compare_transitions(original, stitch_signature(pes))
    return len(needles), len(colors), transitions


def run_wilcom(action, data, args):
    script = Path(__file__).with_name("wilcom-e42h.ps1").read_text(encoding="utf-8")
    loader = (
        "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);"
        "$packet=ConvertFrom-Json -InputObject ([Console]::In.ReadToEnd());"
        "& ([scriptblock]::Create($packet.script)) $packet.action $packet.data"
    )
    encoded = base64.b64encode(loader.encode("utf-16-le")).decode("ascii")
    packet = json.dumps({"script": script, "action": action, "data": base64.b64encode(data).decode("ascii")})
    if args.host.startswith("-"):
        raise ValueError("invalid Windows hostname")
    ssh = ["ssh", "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", f"User={args.user}"]
    if args.identity is not None:
        ssh += ["-S", "none", "-o", "StrictHostKeyChecking=yes", "-o", "IdentitiesOnly=yes", "-i", str(args.identity)]
    else:
        ssh += ["-S", str(args.socket)]
    result = subprocess.run(
        ssh + [args.host, f"powershell.exe -NoProfile -NonInteractive -EncodedCommand {encoded}"],
        input=packet, capture_output=True, text=True, encoding="utf-8", timeout=60,
    )
    if result.returncode:
        raise ValueError(f"Windows export failed: {result.stderr.strip()}")
    return {key: base64.b64decode(value, validate=True) for key, value in json.loads(result.stdout).items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="PES exported by ZigZag")
    parser.add_argument("output", type=Path, help="destination EMB")
    parser.add_argument("--host", required=True, help="Windows SSH IP or hostname")
    parser.add_argument("--user", required=True, help="Windows SSH username")
    connection = parser.add_mutually_exclusive_group()
    connection.add_argument("--socket", type=Path, default=Path.home() / ".ssh" / "zigzag-wilcom.sock")
    connection.add_argument("--identity", type=Path, help="private SSH key for a fresh connection")
    args = parser.parse_args()
    if args.output.suffix.lower() != ".emb":
        parser.error("the output filename must end in .emb")
    try:
        import olefile
        from pyembroidery import read_pec, read_pes
    except ImportError:
        parser.exit(1, "Install olefile and pyembroidery to run the local Wilcom bridge.\n")

    temp = None
    try:
        source = args.source.read_bytes()
        check_source(source)
        emb = run_wilcom("create", source, args)["emb"]
        if not emb.startswith(CFB_MAGIC):
            raise ValueError("Wilcom returned an unrecognized EMB container")
        check_stored_minimum(emb, olefile)
        readback = run_wilcom("verify", emb, args)
        count, stops, transitions = require_match(source, readback["pes"], readback["pec"], read_pes, read_pec)
        with tempfile.NamedTemporaryFile(dir=args.output.parent, delete=False) as file:
            temp = Path(file.name)
            file.write(emb)
        os.replace(temp, args.output)
        print(f"Verified {count} needle points, {stops} color blocks and {transitions} transitions. Wrote {args.output}.")
    except (OSError, ValueError, OverflowError, IndexError, KeyError, struct.error, zlib.error, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")
    finally:
        if temp is not None:
            temp.unlink(missing_ok=True)


if __name__ == "__main__":
    main()
