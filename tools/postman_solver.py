import json
import sys
from ortools.sat.python import cp_model

data = json.load(sys.stdin)
n = data["n"]
hint = data["hint"]
limit = data["limit"]
m = cp_model.CpModel()
rank = [m.new_int_var(0, n - 1, f"rank{i}") for i in range(n)]
rev = [m.new_bool_var(f"rev{i}") for i in range(n)]
arcs = []
starts = []
out = {}
crossed = {}
cut_vars = []
costs = []
connections = {}
preferred = {}
explicit_cuts = set()
continuous = {}
for k, h in enumerate(hint):
    m.add_hint(rank[k], k)
    m.add_hint(rev[k], h % 2)
    arcs.extend([(2*k+1, 2*k+1, rev[k]), (2*k+2, 2*k+2, ~rev[k])])

# The dummy node opens the circuit at any oriented section. The hint is
# used for warm-starting only.
for i, (arrival, departure) in enumerate(data["ports"]):
    start = m.new_bool_var(f"start{i}")
    end = m.new_bool_var(f"end{i}")
    m.add(rank[i // 2] == 0).only_enforce_if(start)
    m.add(rank[i // 2] == n - 1).only_enforce_if(end)
    arcs.extend([(0, i + 1, start), (i + 1, 0, end)])
    starts.append(start)
    costs.extend([arrival * start, departure * end])
    m.add_hint(start, int(i == hint[0]))
    m.add_hint(end, int(i == hint[-1]))

for arc, (i, j, cut, length, rows) in enumerate(data["arcs"]):
    node_a, node_b = i//2, j//2
    x = m.new_bool_var(f"arc{arc}")
    m.add(rank[node_b] == rank[node_a]+1).only_enforce_if(x)
    already = []
    for k, count in rows:
        if k == node_a:
            already.append(count)
            continue
        key = (k, node_a)
        if key not in crossed:
            earlier = m.new_bool_var(f"earlier{k}_{node_a}")
            m.add(rank[k] < rank[node_a]).only_enforce_if(earlier)
            m.add(rank[k] >= rank[node_a]).only_enforce_if(~earlier)
            crossed[key] = earlier
        already.append(count * crossed[key])
    if already:
        m.add(sum(already) <= limit).only_enforce_if(x)
    if cut:
        cut_vars.append(x)
        explicit_cuts.add((i,j))
    else:
        continuous.setdefault((i,j), []).append(x)
    costs.append(length*x)
    key = (i,j)
    if key not in connections:
        connections[key] = []
    connections[key].append(x)
    winner = (cut, bool(rows), length)
    if key not in preferred or winner < preferred[key][0]:
        preferred[key] = (winner, x)
    arcs.append((i+1,j+1,x))
    out.setdefault(i, []).append((j,x))

m.add_circuit(arcs)
for solution in data["excluded"]:
    pairs = list(zip(solution,solution[1:]))
    m.add(sum(x for key in pairs for x in connections.get(key, [])) <= len(pairs)-1)
for i, j, prefix in data.get("failures", []):
    # A failed transition may still work when a different set of rows has been
    # sewn. Only rule out replaying that same seam with the same sewn set.
    earlier_set = {k//2 for k in prefix[:-1]}
    lead = i//2
    changed = []
    for k in range(n):
        if k == lead:
            continue
        key = (k,lead)
        if key not in crossed:
            earlier = m.new_bool_var(f"earlier{k}_{lead}")
            m.add(rank[k] < rank[lead]).only_enforce_if(earlier)
            m.add(rank[k] >= rank[lead]).only_enforce_if(~earlier)
            crossed[key] = earlier
        changed.append(~crossed[key] if k in earlier_set else crossed[key])
    for x in continuous.get((i,j), []):
        m.add_bool_or([~x,*changed])
for i, j, blockers in data.get("conflicts", []):
    # Prefer a different order/orientation among the few sections whose
    # reduced prefix still cut in the real planner.
    lead = i // 2
    changed = []
    for k in blockers:
        node = k // 2
        key = (node, lead)
        if key not in crossed:
            earlier = m.new_bool_var(f"earlier{node}_{lead}")
            m.add(rank[node] < rank[lead]).only_enforce_if(earlier)
            m.add(rank[node] >= rank[lead]).only_enforce_if(~earlier)
            crossed[key] = earlier
        changed.extend([~crossed[key], ~rev[node] if k % 2 else rev[node]])
    for x in continuous.get((i, j), []):
        m.add_bool_or([~x, *changed])
for key in zip(hint,hint[1:]):
    if key in preferred:
        m.add_hint(preferred[key][1], 1)

m.add(sum(cut_vars) <= data["cut_limit"])
# Prefer known continuous seams among equally good trim counts. This is
# a secondary objective, not a restriction on the whole-graph search.
known = [(i, j) for i, j in zip(hint, hint[1:])
         if (i, j) in connections and (i, j) not in explicit_cuts]
retained = [x for key in known for x in connections[key]]
m.minimize((sum(cut_vars)*10**10)-sum(retained)*10**7+sum(costs))
s = cp_model.CpSolver()
s.parameters.max_time_in_seconds = data.get("seconds", 12)
s.parameters.num_search_workers = 4
# Keep ordinary solution hints. OR-Tools 9.15 on macOS can abort in its
# L1 hint-repair worker when a neighborhood fixes some hinted variables.
s.parameters.repair_hint = False
s.parameters.random_seed = 41 + len(data["excluded"])

# A large-neighborhood solve keeps the route's proven runs intact and
# changes their joints. Small graphs fit in a direct whole-graph solve.
if n > 30:
    cuts = [(i, j) for i, j in zip(hint, hint[1:]) if (i, j) in explicit_cuts]
    boundary = {i // 2 for pair in cuts for i in pair}
    boundary.update(data.get("blockers", []))
    boundary.update((0, n - 1))
    retries = data.get("attempt", 0)
    radius = 2 * (1 + retries)
    neighbors = set(boundary)
    for i in boundary:
        neighbors.update(range(max(0, i - radius), min(n, i + radius + 1)))
        nearby = sorted(
            (length, a // 2 if b // 2 == i else b // 2)
            for a, b, cut, length, _ in data["arcs"]
            if not cut and i in (a // 2, b // 2)
        )
        neighbors.update(list(dict.fromkeys(k for _, k in nearby))[:18 * (1 + retries)])
    if retries == 0 and len(neighbors) < n:
        for i, j in known:
            if i // 2 not in neighbors or j // 2 not in neighbors:
                m.add(sum(connections[(i, j)]) == 1)

status = s.solve(m)
print(f"postman CP-SAT: {n} pieces, {len(connections)} pairs, {s.status_name(status)}", file=sys.stderr)
if status not in (cp_model.OPTIMAL, cp_model.FEASIBLE):
    print("[]")
    sys.exit(0)
print(f"postman CP-SAT predicted cuts: {sum(s.value(x) for x in cut_vars)}",file=sys.stderr)
order = [next(i for i, x in enumerate(starts) if s.value(x))]
while len(order) < n:
    order.append(next(j for j,x in out[order[-1]] if s.value(x)))
print(json.dumps(order))
