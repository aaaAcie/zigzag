//! Tatami fill: parallel rows at an angle, split into monotone sections that
//! can each be sewn back-and-forth without leaving the shape.
//!
//! The approach follows the classic scanline method also used by Ink/Stitch:
//! rotate the shape so rows are horizontal, intersect each row with the
//! outline (honoring the fill rule), group row intervals into sections, then
//! stitch each section boustrophedon with staggered needle penetrations.

use crate::geom::{FillRule, P, Polyline};

#[derive(Clone, Debug)]
pub struct FillParams {
    /// Row direction, radians.
    pub angle: f64,
    /// Distance between rows, units.
    pub spacing: f64,
    /// Max stitch length along a row, units.
    pub len: f64,
    /// Shrink each row end by this much (for underlay), units.
    pub inset: f64,
    /// Extend each row end by this much (pull compensation), units.
    pub pull: f64,
    /// Number of rows in the stagger cycle (tatami pattern).
    pub stagger: u32,
    /// Sew rows from the bottom up (for caps: push puckering away from the brim seam).
    pub bottom_up: bool,
    /// No stitch shorter than this, units. Rows closer together than that
    /// can't be sewn one after the next (the turn at each row's end would
    /// be too short a stitch), so they're sewn every second (or third…)
    /// row one way and the rows between on the way back: the same needle
    /// points, with turns two (or three…) rows long.
    pub min_stitch: f64,
    /// The point the rows, and the needle points along them, are laid out
    /// from (see [`crate::svg::Shape::origin`]): shapes with one origin
    /// and the same settings line up; a shape moved with its origin is
    /// sewn as it was.
    pub origin: P,
    /// A patterned fill (Program Split): the needle also goes down
    /// wherever a row crosses one of this motif's lines, tiled from
    /// `origin` (see [`crate::stitch::motif`]).
    pub pattern: Option<crate::stitch::motif::Motif>,
    /// Optional Closest Join entry target (in original design coordinates).
    /// When set, a monotone section whose closest point to `entry_target` lies
    /// along an interior waist row enters at that waist point, walks a buried
    /// running-stitch spine under the unsewn first half to its top edge, and
    /// stitches both halves as one continuous run (Wilcom Two-Pass Entry).
    pub entry_target: Option<P>,
    /// Optional Closest Join exit target (in original design coordinates).
    /// When set, a monotone section whose closest point to `exit_target` lies
    /// along an interior waist row splits into two halves so the fill meets
    /// and finishes right at that waist point (Wilcom Closest Join).
    pub exit_target: Option<P>,
    /// Feathered / jagged edge depth in units (0 = crisp edge). Indents each
    /// row's left/right ends organically for soft needle-painting color blends.
    pub feather: f64,
}

struct Edge {
    y0: f64,
    y1: f64,
    x0: f64,
    dxdy: f64,
    dir: i32,
}

#[derive(Clone)]
struct Row {
    k: i64,
    y: f64,
    xa: f64,
    xb: f64,
    /// The row's ends before pull widens them (inset for underlay): what
    /// decides which rows it lies over.
    ra: f64,
    rb: f64,
    /// A stitch straight from the row before's end to this one's start
    /// would leave the shape (the ends are far apart along a slanting or
    /// wavy edge): the way between them is along the rows instead.
    dogleg: bool,
}

/// Returns one stitched polyline per section, in original coordinates.
pub fn tatami(rings: &[Polyline], rule: FillRule, p: &FillParams) -> Vec<Polyline> {
    let (c, s) = ((-p.angle).cos(), (-p.angle).sin());
    let mut edges: Vec<Edge> = Vec::new();
    for ring in rings {
        let n = ring.len();
        if n < 3 {
            continue;
        }
        for i in 0..n {
            let a = (ring[i] - p.origin).rotate(c, s);
            let b = (ring[(i + 1) % n] - p.origin).rotate(c, s);
            if (a.y - b.y).abs() < 1e-9 {
                continue;
            }
            let (top, bot, dir) = if a.y < b.y { (a, b, 1) } else { (b, a, -1) };
            edges.push(Edge {
                y0: top.y,
                y1: bot.y,
                x0: top.x,
                dxdy: (bot.x - top.x) / (bot.y - top.y),
                dir,
            });
        }
    }
    if edges.is_empty() {
        return Vec::new();
    }
    edges.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
    let ymin = edges[0].y0;
    let ymax = edges.iter().map(|e| e.y1).fold(f64::NEG_INFINITY, f64::max);

    // Rows sit on a grid laid out from the origin, so neighbouring shapes
    // with the same settings (and origin) line up.
    let k_lo = (ymin / p.spacing - 0.5).ceil() as i64;
    let k_hi = (ymax / p.spacing - 0.5).floor() as i64;
    let shrink = p.inset - p.pull;
    let min_row = (p.spacing * 0.5).max(3.0);

    let mut active: Vec<usize> = Vec::new();
    let mut next = 0usize;
    let mut xs: Vec<(f64, i32)> = Vec::new();
    let mut rows: Vec<Vec<Row>> = Vec::new(); // grouped per k
    // The edges crossing the gap between row k and the next, per k: what
    // decides whether a stitch joining the two rows stays inside.
    let mut gaps: Vec<Vec<usize>> = Vec::new();
    for k in k_lo..=k_hi {
        let y = (k as f64 + 0.5) * p.spacing;
        while next < edges.len() && edges[next].y0 <= y {
            active.push(next);
            next += 1;
        }
        if k > k_lo {
            // Still active from the row before, or starting by this one.
            gaps.push(active.clone());
        }
        active.retain(|&e| edges[e].y1 > y);
        xs.clear();
        xs.extend(active.iter().map(|&e| {
            let e = &edges[e];
            (e.x0 + (y - e.y0) * e.dxdy, e.dir)
        }));
        xs.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut w = 0;
        let mut start = 0.0;
        let mut spans: Vec<(f64, f64)> = Vec::new();
        for &(x, d) in &xs {
            let was = rule.inside(w);
            w += d;
            let now = rule.inside(w);
            if !was && now {
                start = x;
            } else if was && !now {
                spans.push((start, x));
            }
        }
        let mut ivs = Vec::new();
        for (i, &(a, b)) in spans.iter().enumerate() {
            // (Too narrow to sew is judged by the shape's own width:
            // widening the rows for pull doesn't make a sliver or a neck
            // sewable.)
            if b - a - 2.0 * p.inset < min_row {
                continue;
            }
            // Widened for pull, a row reaches past the outline, but not
            // across a gap to the next row on its line: across a notch or
            // a slit narrower than the two widenings and a pull's width of
            // cloth left between, each side takes half of what's over.
            let room = |gap: f64| {
                if p.pull > 0.0 {
                    ((gap - p.pull) * 0.5).clamp(0.0, p.pull)
                } else {
                    p.pull
                }
            };
            let (mut ga, mut gb) = (p.pull, p.pull);
            if i > 0 {
                ga = room(a - spans[i - 1].1);
            }
            if let Some(n) = spans.get(i + 1) {
                gb = room(n.0 - b);
            }
            ivs.push(Row {
                k,
                y,
                xa: a + p.inset - ga,
                xb: b - p.inset + gb,
                ra: a + p.inset,
                rb: b - p.inset,
                dogleg: false,
            });
        }
        rows.push(ivs);
    }

    if p.bottom_up {
        rows.reverse();
    }

    // Rows in a section are joined end to end with a straight stitch. Only
    // continue a section if that stitch stays inside the shape; otherwise a
    // big jump in the row ends (a stem meeting a crossbar) would cut a corner.
    let (cb0, sb0) = (p.angle.cos(), p.angle.sin());
    let connects_inside = |section: &[Row], next: &Row| -> bool {
        let last = section.last().unwrap();
        // Last row runs forward (ends at xb) when the section has an odd row count.
        let at_b = section.len() % 2 == 1;
        let (x0, x1, inward) = if at_b {
            (last.xb, next.xb, -1.0)
        } else {
            (last.xa, next.xa, 1.0)
        };
        // (From just inside the outline: rows widened for pull end past
        // it, where nothing is inside.)
        let eps = 1.0f64
            .min((last.xb - last.xa) * 0.25)
            .min((next.xb - next.xa) * 0.25)
            + (-shrink).max(0.0);
        let a = P::new(x0 + inward * eps, last.y);
        let b = P::new(x1 + inward * eps, next.y);
        let gap = (last.k - next.k)
            .abs()
            .eq(&1)
            .then(|| gaps.get((last.k.min(next.k) - k_lo) as usize))
            .flatten();
        (1..4).all(|k| {
            let q = a.lerp(b, k as f64 / 4.0);
            match gap {
                // The winding at q, from only the edges between the rows
                // (the outline can have thousands of points).
                Some(gap) => {
                    let mut w = 0;
                    for &e in gap {
                        let e = &edges[e];
                        if e.y0 <= q.y && q.y < e.y1 && e.x0 + (q.y - e.y0) * e.dxdy < q.x {
                            w += e.dir;
                        }
                    }
                    rule.inside(w)
                }
                None => crate::geom::point_inside(rings, rule, q.rotate(cb0, sb0) + p.origin),
            }
        })
    };

    // The rows are sewn one after the next (not in passes: see `min_stitch`).
    let one_pass = !(p.min_stitch > p.spacing && p.spacing > 0.0);

    // Group intervals into sections: an interval continues a section when it is
    // the only overlap of that section's last interval (and vice versa).
    let mut sections: Vec<Vec<Row>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for ivs in rows {
        if ivs.is_empty() {
            open.clear();
            continue;
        }
        let mut hits = vec![0u32; open.len()];
        let cands: Vec<Vec<usize>> = ivs
            .iter()
            .map(|iv| {
                let c: Vec<usize> = open
                    .iter()
                    .enumerate()
                    .filter(|(_, si)| {
                        let last = sections[**si].last().unwrap();
                        last.ra < iv.rb && iv.ra < last.rb
                    })
                    .map(|(i, _)| i)
                    .collect();
                for &i in &c {
                    hits[i] += 1;
                }
                c
            })
            .collect();
        let mut new_open = Vec::with_capacity(ivs.len());
        for (mut iv, c) in ivs.into_iter().zip(cands) {
            if c.len() == 1 && hits[c[0]] == 1 {
                // The one row over the one row before: the same section.
                // Where a stitch between their ends would cut a corner (a
                // stem meeting a crossbar, a row at a wavy edge), the two
                // are joined along the rows (see `dogleg`). A row split
                // off there would be a section of its own, a row or two
                // sewn after the rest, with the thread taken to it across
                // rows already sewn. (Rows sewn in passes go by the old
                // way: their turns skip rows.)
                let inside = connects_inside(&sections[open[c[0]]], &iv);
                if inside || one_pass {
                    iv.dogleg = !inside;
                    sections[open[c[0]]].push(iv);
                    new_open.push(open[c[0]]);
                    continue;
                }
            }
            {
                sections.push(vec![iv]);
                new_open.push(sections.len() - 1);
            }
        }
        open = new_open;
    }

    let (cb, sb) = (p.angle.cos(), p.angle.sin());
    let stagger = p.stagger.max(1) as i64;
    let min_end = (p.len * 0.25).min(5.0).max(p.min_stitch);
    // A patterned fill's needle points, row by row (in the turned frame).
    let crossings = p
        .pattern
        .as_ref()
        .map(|m| m.crossings(rings, p.origin, p.angle, p.spacing))
        .unwrap_or_default();
    // Where a pattern point falls, the row's own points that near give way
    // (a stitch that short would blur it), and pattern points that near
    // each other count once.
    let clear = (p.len * 0.3).max(p.min_stitch);
    let hash_u01 = |a: i64, b: i64, salt: u64| -> f64 {
        let mut x = (a as u64)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (b as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
            ^ salt;
        x ^= x >> 30;
        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x ^= x >> 27;
        x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
        (x & 0xFFFF) as f64 / 65535.0
    };
    let row_ends = |r: &Row| -> (f64, f64) {
        if p.feather <= 0.0 {
            return (r.xa, r.xb);
        }
        let w = r.xb - r.xa;
        // True needle-painting long-short feathering: engage smoothly from 1.8 mm
        // upward so medium variegated patches (3–6 mm) interlock naturally instead of
        // showing cut-out sticker edges.
        let scale = ((w - 18.0) / 28.0).clamp(0.0, 1.0);
        let max_f = (p.feather * scale).min(w * 0.32).max(0.0);
        if max_f <= 1.0 {
            return (r.xa, r.xb);
        }
        let jitter = |k: i64, salt: u64| -> f64 {
            let u = hash_u01(k, 0, salt);
            // Long-short rhythm: alternating short/long teeth with organic randomness.
            let alt = if k.rem_euclid(2) == 0 { 0.15 } else { 0.85 };
            (0.55 * u + 0.45 * alt).clamp(0.0, 1.0)
        };
        let la = max_f * jitter(r.k, 0xA5A5_1234_5678_9ABC);
        let lb = max_f * jitter(r.k, 0x5A5A_FEDC_BA98_7654);
        (r.xa + la, r.xb - lb)
    };
    let needles = |r: &Row, xa: f64, xb: f64, off: f64| -> Vec<f64> {
        let m0 = ((xa + min_end - off) / p.len).ceil() as i64;
        let m1 = ((xb - min_end - off) / p.len).floor() as i64;
        let mut reg: Vec<f64> = Vec::with_capacity((m1 - m0 + 1).max(0) as usize);
        for m in m0..=m1 {
            let mut x = off + m as f64 * p.len;
            // Random Tatami / Long-Short interior penetration jitter when `feather > 0`
            // (eliminates mechanical brick-wall diagonal lines while keeping `feather == 0`
            // crisp badge Tatami 100% unchanged).
            if p.feather > 0.0 && p.pattern.is_none() {
                let u = hash_u01(r.k, m, 0xD1B5_4A32_D192_ED03);
                let delta = (u - 0.5) * 0.36 * p.len;
                let cand = x + delta;
                if cand >= xa + min_end
                    && cand <= xb - min_end
                    && reg.last().is_none_or(|&prev| cand - prev >= p.min_stitch.max(10.0))
                {
                    x = cand;
                }
            }
            reg.push(x);
        }
        let Some(xs) = crossings.get(&r.k) else {
            return reg;
        };
        let mut pat: Vec<f64> = Vec::new();
        for &x in xs {
            if x >= xa + min_end
                && x <= xb - min_end
                && pat.last().is_none_or(|&l| x - l >= p.min_stitch.max(1.0))
            {
                pat.push(x);
            }
        }
        let mut all: Vec<f64> = reg
            .into_iter()
            .filter(|&x| pat.iter().all(|&q| (q - x).abs() >= clear))
            .chain(pat.iter().copied())
            .collect();
        all.sort_unstable_by(f64::total_cmp);
        all
    };
    let stitch_rows_rot =
        |rows: &[Row], rev: bool, start_near: Option<P>, end_near: Option<P>| -> Polyline {
        let mut pts: Polyline = Vec::with_capacity(rows.len() * 4);
        // The order the rows are sewn in: as they come, or in `skip`
        // passes of every `skip`th row, there and back.
        let skip = if p.min_stitch > p.spacing && p.spacing > 0.0 {
            (p.min_stitch / p.spacing).ceil() as usize
        } else {
            1
        };
        let mut order: Vec<usize> = Vec::with_capacity(rows.len());
        if rev && skip == 1 {
            order.extend((0..rows.len()).rev());
        } else {
            for pass in 0..skip.min(rows.len()) {
                let at = order.len();
                order.extend((pass..rows.len()).step_by(skip));
                if pass % 2 == 1 {
                    order[at..].reverse();
                }
                // A pass begins beside the row the last one ended on: too
                // near. So it begins at its first row that's far enough,
                // comes back for the ones before, and goes on from there:
                // every turn is long enough.
                if pass > 0 {
                    let last = order[at - 1];
                    if let Some(j) = order[at..].iter().position(|k| k.abs_diff(last) >= skip) {
                        order[at..=at + j].reverse();
                    }
                }
            }
            if rev {
                order.reverse();
            }
        }
        let flip_parity = if let Some(t_rot) = end_near
            && let Some(&last_k) = order.last()
        {
            let last_r = &rows[last_k];
            let want_fwd =
                P::new(last_r.xb, last_r.y).dist(t_rot) <= P::new(last_r.xa, last_r.y).dist(t_rot);
            ((order.len() - 1) % 2 == 0) != want_fwd
        } else if let Some(s_rot) = start_near
            && let Some(&first_k) = order.first()
        {
            let first_r = &rows[first_k];
            let want_fwd = P::new(first_r.xa, first_r.y).dist(s_rot)
                <= P::new(first_r.xb, first_r.y).dist(s_rot);
            !want_fwd
        } else {
            false
        };
        // (The row sewn last: its place among the section's rows.)
        let mut last_row: Option<usize> = None;
        for (ri, &k) in order.iter().enumerate() {
            let r = &rows[k];
            let (rxa, rxb) = row_ends(r);
            let forward = (ri % 2 == 0) ^ flip_parity;
            let off = if p.feather > 0.0 && p.pattern.is_none() {
                // Organic randomized row phase for needle-painting long-short fills.
                hash_u01(r.k, 1, 0x94D0_49BB_1331_11EB) * p.len
            } else {
                (r.k.rem_euclid(stagger)) as f64 * p.len / stagger as f64
            };
            let (xs, xe) = if forward { (rxa, rxb) } else { (rxb, rxa) };
            let start = P::new(xs, r.y);
            match pts.last().copied() {
                // The last row ended too near for a stitch between
                // (a pass of one row, or rows that meet at a shape's
                // tip): one needle point turns the corner, whichever
                // of the two reaches further out, so neither row stops
                // short of the outline.
                Some(prev) if prev.dist(start) < p.min_stitch => {
                    let further = if forward {
                        start.x < prev.x
                    } else {
                        start.x > prev.x
                    };
                    if further {
                        *pts.last_mut().unwrap() = start;
                    }
                }
                Some(_) => {
                    // Travel from the previous row's end along the
                    // outline. To a row some way off (where a pass
                    // over the rows ends and the next begins), by the
                    // ends of the rows between, `skip` rows a stitch:
                    // straight there could leave the shape.
                    if let Some(from) = last_row {
                        let hops = from.abs_diff(k) / skip.max(1);
                        for h in 1..hops {
                            let m = if k > from {
                                from + h * skip
                            } else {
                                from - h * skip
                            };
                            let via = &rows[m];
                            let (vxa, vxb) = row_ends(via);
                            let vx = if p.feather > 0.0 {
                                // Stay tucked behind the feathered tips so multi-row
                                // return hops stay buried under the feathered stitches.
                                let w = (via.xb - via.xa).max(0.0);
                                let tuck = p.feather.min(w * 0.30);
                                if forward {
                                    (via.xa + tuck).clamp(vxa, vxb)
                                } else {
                                    (via.xb - tuck).clamp(vxa, vxb)
                                }
                            } else if forward {
                                via.xa
                            } else {
                                via.xb
                            };
                            pts.push(P::new(vx, via.y));
                        }
                    }
                    let prev = *pts.last().unwrap();
                    // Round a corner the straight way would cut: back
                    // along the row just sewn to where this one is
                    // over it, across, and along this row's line to
                    // its start. All of it on a row or under one.
                    let mut legs = vec![prev];
                    if p.feather > 0.0 && (prev.x - start.x).abs() >= p.min_stitch.max(3.0) {
                        // Tuck the row turn behind the shorter feathered tooth so
                        // adjacent long/short tips NEVER connect with a visible
                        // diagonal sawtooth border (`\/\/\/`).
                        let inner_x = if forward {
                            prev.x.max(start.x).clamp(rxa, rxb)
                        } else {
                            prev.x.min(start.x).clamp(rxa, rxb)
                        };
                        for q in [P::new(inner_x, prev.y), P::new(inner_x, r.y)] {
                            if legs.last().is_some_and(|l| l.dist(q) >= p.min_stitch.max(1.0)) {
                                legs.push(q);
                            }
                        }
                    } else if r.dogleg && skip == 1 {
                        let x = prev.x.clamp(rxa, rxb);
                        for q in [P::new(x, prev.y), P::new(x, r.y)] {
                            if legs.last().is_some_and(|l| l.dist(q) > 1e-6) {
                                legs.push(q);
                            }
                        }
                    }
                    legs.push(start);
                    for w in legs.windows(2) {
                        let d = w[0].dist(w[1]);
                        let n = (d / p.len).ceil() as usize;
                        for i in 1..n {
                            pts.push(w[0].lerp(w[1], i as f64 / n as f64));
                        }
                        if d > 1e-6 {
                            pts.push(w[1]);
                        }
                    }
                    if pts.last().is_some_and(|l| l.dist(start) > 1e-6) {
                        pts.push(start);
                    }
                }
                None => pts.push(start),
            }
            last_row = Some(k);
            let mut push = |q: P| {
                // Split the (rare) over-long first/last stitch of a row.
                let prev = *pts.last().unwrap();
                let n = (prev.dist(q) / p.len).ceil() as usize;
                for i in 1..n {
                    pts.push(prev.lerp(q, i as f64 / n as f64));
                }
                pts.push(q);
            };
            let xs_row = needles(r, rxa, rxb, off);
            if forward {
                xs_row.iter().for_each(|&x| push(P::new(x, r.y)));
            } else {
                xs_row.iter().rev().for_each(|&x| push(P::new(x, r.y)));
            }
            push(P::new(xe, r.y));
        }
        pts
    };
    let to_world = |mut pts: Polyline| -> Polyline {
        for q in pts.iter_mut() {
            *q = q.rotate(cb, sb) + p.origin;
        }
        pts
    };
    let stitch_rows = |rows: &[Row], rev: bool, end_near: Option<P>| -> Polyline {
        to_world(stitch_rows_rot(rows, rev, None, end_near))
    };
    let push_subdivided = |pts: &mut Polyline, target: P| {
        if let Some(&prev) = pts.last() {
            let d = prev.dist(target);
            if d < 1e-6 {
                return;
            }
            let n = (d / p.len).ceil() as usize;
            for i in 1..n {
                pts.push(prev.lerp(target, i as f64 / n as f64));
            }
        }
        pts.push(target);
    };
    // Two-Pass Buried-Spine Entry: enter at interior waist row `m` (closest end
    // to `e_rot`), run a buried running-stitch spine safely inside `rows[..m]`
    // up to row 0, then stitch `rows[..m]` (covering the spine) and seamlessly
    // continue into `rows[m..]` — all as one continuous polyline with zero trims.
    let stitch_two_pass_entry =
        |rows: &[Row], m: usize, e_rot: P, end_near: Option<P>| -> Polyline {
            let skip_local = if p.min_stitch > p.spacing && p.spacing > 0.0 {
                (p.min_stitch / p.spacing).ceil() as usize
            } else {
                1
            };
            let rm = &rows[m];
            let entry_x = if P::new(rm.xa, rm.y).dist(e_rot) <= P::new(rm.xb, rm.y).dist(e_rot) {
                rm.xa
            } else {
                rm.xb
            };
            let entry_pt = P::new(entry_x, rm.y);
            let mut combined: Polyline = Vec::with_capacity(rows.len() * 5);
            if skip_local % 2 == 0 {
                // Even-pass fills (e.g. skip=2): `[..m]` reversed starts at row m-1
                // and finishes back at row m-2, right beside row m — no buried spine needed.
                let mut first_half_rev: Vec<Row> = rows[..m].to_vec();
                first_half_rev.reverse();
                let part1 = stitch_rows_rot(&first_half_rev, false, Some(entry_pt), None);
                combined.push(entry_pt);
                for &q in &part1 {
                    push_subdivided(&mut combined, q);
                }
                let p1_last = combined.last().copied().unwrap_or(entry_pt);
                let part2 = stitch_rows_rot(&rows[m..], false, Some(p1_last), end_near);
                for &q in &part2 {
                    push_subdivided(&mut combined, q);
                }
                return to_world(combined);
            }
            let part1 = stitch_rows_rot(&rows[..m], false, None, None);
            let Some(&p1_first) = part1.first() else {
                return stitch_rows(rows, false, end_near);
            };
            combined.push(entry_pt);
            let mut cur_x = entry_x;
            let min_step = (p.len * 0.65).max(p.min_stitch.max(4.0));
            for idx in (0..m).rev() {
                let r = &rows[idx];
                let w = (r.xb - r.xa).max(0.0);
                let margin = (w * 0.20).min(4.0);
                let lo = r.xa + margin;
                let hi = (r.xb - margin).max(lo);
                cur_x = cur_x.clamp(lo, hi);
                let cand = P::new(cur_x, r.y);
                let last = *combined.last().unwrap();
                if idx == 0 || last.dist(cand) >= min_step {
                    push_subdivided(&mut combined, cand);
                }
            }
            push_subdivided(&mut combined, p1_first);
            combined.extend_from_slice(&part1[1..]);
            let p1_last = *combined.last().unwrap();
            let part2 = stitch_rows_rot(&rows[m..], false, Some(p1_last), end_near);
            if let Some(&p2_first) = part2.first() {
                push_subdivided(&mut combined, p2_first);
                combined.extend_from_slice(&part2[1..]);
            }
            to_world(combined)
        };

    let skip = if p.min_stitch > p.spacing && p.spacing > 0.0 {
        (p.min_stitch / p.spacing).ceil() as usize
    } else {
        1
    };
    let entry_rot = p.entry_target.map(|t| (t - p.origin).rotate(c, s));
    let target_rot = p.exit_target.map(|t| (t - p.origin).rotate(c, s));
    let row_dist = |r: &Row, t_rot: P| {
        P::new(r.xa, r.y)
            .dist(t_rot)
            .min(P::new(r.xb, r.y).dist(t_rot))
    };
    // Wilcom Closest Join waist-split: only split the SINGLE section whose
    // interior waist row is globally closest to `exit_target` — and strictly
    // closer than EVERY section's natural end. Never split unrelated sections.
    // Works for both single-pass (`skip == 1`) and multi-pass (`skip >= 2`,
    // e.g. machines with `min_stitch >= 0.4 mm` like Brother M370M/PR).
    let min_half = (skip + 1).max(2);
    let pick_waist = |sections: &[Vec<Row>], t_rot: P| -> Option<(usize, usize)> {
        let global_end_best = sections
            .iter()
            .filter_map(|rows| {
                rows.first()
                    .zip(rows.last())
                    .map(|(a, b)| row_dist(a, t_rot).min(row_dist(b, t_rot)))
            })
            .fold(f64::INFINITY, f64::min);
        sections
            .iter()
            .enumerate()
            .filter(|(_, rows)| rows.len() >= min_half * 2 + 1)
            .filter_map(|(si, rows)| {
                (min_half..=rows.len() - min_half)
                    .map(|m| (si, m, row_dist(&rows[m], t_rot)))
                    .min_by(|a, b| a.2.total_cmp(&b.2))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .filter(|&(_, _, best_d)| best_d + 3.0 < global_end_best)
            .map(|(si, m, _)| (si, m))
    };
    let split_choice: Option<(usize, usize)> = if let Some(t_rot) = target_rot
        && p.pattern.is_none()
    {
        pick_waist(&sections, t_rot)
    } else {
        None
    };
    let entry_choice: Option<(usize, usize)> = if let Some(e_rot) = entry_rot
        && p.pattern.is_none()
        && p.feather <= 0.0
    {
        pick_waist(&sections, e_rot)
    } else {
        None
    };

    let mut out = Vec::with_capacity(sections.len() + usize::from(split_choice.is_some()));
    for (si, rows) in sections.into_iter().enumerate() {
        if let Some((split_si, m)) = split_choice
            && si == split_si
            && let Some(t_rot) = target_rot
        {
            if skip % 2 == 1 {
                // Odd-pass fills traverse from index 0 to the far end:
                // forward on `[..m]` exits at waist `m-1`, reversed on `[m..]`
                // exits at waist `m`. If `entry_target` also lands cleanly inside
                // `[..m]`, enter that first half at the entry waist via buried spine!
                let first_half = if let Some(e_rot) = entry_rot
                    && p.feather <= 0.0
                    && m >= min_half * 2 + 1
                {
                    let end_best = row_dist(&rows[0], e_rot).min(row_dist(&rows[m - 1], e_rot));
                    (min_half..=m - min_half)
                        .map(|me| (me, row_dist(&rows[me], e_rot)))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .filter(|&(_, d)| d + 3.0 < end_best)
                        .map(|(me, _)| stitch_two_pass_entry(&rows[..m], me, e_rot, Some(t_rot)))
                        .unwrap_or_else(|| stitch_rows(&rows[..m], false, Some(t_rot)))
                } else {
                    stitch_rows(&rows[..m], false, Some(t_rot))
                };
                out.push(first_half);
                out.push(stitch_rows(&rows[m..], true, Some(t_rot)));
            } else {
                // Even-pass fills (e.g. skip=2 on 0.4 mm min-stitch machines)
                // go out and back to index 0/1: reversing `[..m]` starts & ends
                // at waist `m-1`/`m-2`, and `[m..]` starts & ends at waist
                // `m`/`m+1` right next to `exit_target`.
                let mut first_half: Vec<Row> = rows[..m].to_vec();
                first_half.reverse();
                out.push(stitch_rows(&first_half, false, Some(t_rot)));
                out.push(stitch_rows(&rows[m..], false, Some(t_rot)));
            }
            continue;
        }
        if let Some((entry_si, m)) = entry_choice
            && si == entry_si
            && let Some(e_rot) = entry_rot
        {
            out.push(stitch_two_pass_entry(&rows, m, e_rot, None));
            continue;
        }
        out.push(stitch_rows(&rows, false, None));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, w: f64) -> Polyline {
        vec![
            P::new(x0, y0),
            P::new(x0 + w, y0),
            P::new(x0 + w, y0 + w),
            P::new(x0, y0 + w),
        ]
    }

    fn params() -> FillParams {
        FillParams {
            angle: 0.0,
            spacing: 2.5,
            len: 30.0,
            inset: 0.0,
            pull: 0.0,
            stagger: 4,
            bottom_up: false,
            min_stitch: 0.0,
            origin: P::default(),
            pattern: None,
            entry_target: None,
            exit_target: None,
            feather: 0.0,
        }
    }

    #[test]
    fn a_fill_laid_out_from_its_origin_moves_with_it() {
        // An L, awkward enough to come out in more than one section.
        let ring = |d: P| -> Polyline {
            [
                (0.0, 0.0),
                (100.0, 0.0),
                (100.0, 37.0),
                (41.0, 37.0),
                (41.0, 113.0),
                (0.0, 113.0),
            ]
            .iter()
            .map(|&(x, y)| P::new(x, y) + d)
            .collect()
        };
        let at = |d: P, origin: P| {
            let p = FillParams {
                angle: 0.4,
                origin,
                ..params()
            };
            tatami(&[ring(d)], FillRule::NonZero, &p)
        };
        let here = at(P::default(), P::default());
        for d in [P::new(1.3, 0.0), P::new(0.0, 1.1), P::new(-37.7, 212.9)] {
            // Moved with its origin: the same stitches, moved.
            let there = at(d, d);
            assert_eq!(there.len(), here.len());
            for (a, b) in there.iter().zip(&here) {
                assert_eq!(a.len(), b.len());
                assert!(a.iter().zip(b).all(|(p, q)| (*p - d).dist(*q) < 1e-6));
            }
        }
        // Moved under an origin that stays put, the rows fall elsewhere.
        let slid = at(P::new(0.0, 1.1), P::default());
        let same = slid.len() == here.len()
            && slid.iter().zip(&here).all(|(a, b)| {
                a.len() == b.len()
                    && a.iter()
                        .zip(b)
                        .all(|(p, q)| (*p - P::new(0.0, 1.1)).dist(*q) < 1e-6)
            });
        assert!(!same);
    }

    #[test]
    fn a_stem_under_a_crossbar_is_one_section_joined_along_the_rows() {
        // A T: the crossbar's rows, then the stem's. A stitch from the
        // end of the last crossbar row to the stem would cut the corner
        // outside the shape, so the stem used to be a section of its own
        // (and a row or two split off like that at a wavy edge was sewn
        // after the rest, the thread taken to it across the fill). Now
        // it's the same section: back along the crossbar's last row to
        // over the stem, and on.
        let t = [vec![
            P::new(0.0, 0.0),
            P::new(300.0, 0.0),
            P::new(300.0, 50.0),
            P::new(180.0, 50.0),
            P::new(180.0, 200.0),
            P::new(120.0, 200.0),
            P::new(120.0, 50.0),
            P::new(0.0, 50.0),
        ]];
        let sections = tatami(&t, FillRule::NonZero, &params());
        assert_eq!(sections.len(), 1);
        let pts = &sections[0];
        // Every stitch stays in the T: no corner cut across the open
        // cloth beside the stem.
        for w in pts.windows(2) {
            for k in 0..=4 {
                let q = w[0].lerp(w[1], k as f64 / 4.0);
                let inside = if q.y <= 50.0 {
                    q.x > -0.01 && q.x < 300.01
                } else {
                    q.x > 119.99 && q.x < 180.01
                };
                assert!(inside && q.y > -0.01 && q.y < 200.01, "{q:?}");
            }
        }
        // And all of it is sewn: rows the crossbar's width, rows the
        // stem's, down to its foot.
        assert!(pts.iter().any(|q| q.x < 1.0) && pts.iter().any(|q| q.x > 299.0));
        assert!(pts.iter().any(|q| q.y > 195.0));
        // In passes (a shortest stitch longer than the rows are apart) the
        // turns skip rows, and the two stay separate, as before.
        let passes = FillParams {
            min_stitch: 4.0,
            ..params()
        };
        assert_eq!(tatami(&t, FillRule::NonZero, &passes).len(), 2);
    }

    #[test]
    fn rows_closer_than_the_shortest_stitch_are_sewn_in_passes() {
        let sq = [square(0.0, 0.0, 100.0)];
        let usual = tatami(&sq, FillRule::NonZero, &params()).remove(0);
        // The same needle points, whatever the order (and however often:
        // the way from one pass to the next goes by row ends it has sewn).
        let key = |q: &P| ((q.x * 1e3).round() as i64, (q.y * 1e3).round() as i64);
        let sorted = |pts: &[P]| {
            let mut k: Vec<_> = pts.iter().map(key).collect();
            k.sort();
            k.dedup();
            k
        };
        // 0.4 mm over 0.25 mm rows: every second row, then the rows
        // between. 0.4 mm over 0.15 mm rows: three passes.
        for (spacing, passes) in [(2.5, 2.0), (1.5, 3.0)] {
            let mut p = params();
            p.spacing = spacing;
            let plain = tatami(&sq, FillRule::NonZero, &p).remove(0);
            p.min_stitch = 4.0;
            let s = tatami(&sq, FillRule::NonZero, &p).remove(0);
            let shortest = s
                .windows(2)
                .map(|w| w[0].dist(w[1]))
                .fold(f64::INFINITY, f64::min);
            assert!(shortest >= 4.0 - 1e-9, "{spacing}: a {shortest} stitch");
            assert_eq!(
                sorted(&s),
                sorted(&plain),
                "{spacing}: the same needle points"
            );
            // Each turn is a stitch up the edge, `passes` rows long.
            let turns: Vec<f64> = s
                .windows(2)
                .filter(|w| (w[0].x - w[1].x).abs() < 1e-6)
                .map(|w| (w[0].y - w[1].y).abs())
                .collect();
            assert!(turns.len() > 30);
            assert!(
                turns.iter().all(|t| *t >= spacing * passes - 1e-6),
                "{spacing}"
            );
            assert!(s.windows(2).all(|w| w[0].dist(w[1]) <= 30.0 + 1e-6));
        }
        // Rows no closer than the shortest stitch are sewn as ever.
        let mut p = params();
        p.min_stitch = 2.5;
        assert_eq!(tatami(&sq, FillRule::NonZero, &p).remove(0), usual);
        // A section of one row, or two, has nowhere to go but the next row.
        let mut p = params();
        p.min_stitch = 4.0;
        let sliver = [vec![
            P::new(0.0, 0.0),
            P::new(100.0, 0.0),
            P::new(100.0, 4.0),
            P::new(0.0, 4.0),
        ]];
        let s = tatami(&sliver, FillRule::NonZero, &p).remove(0);
        assert!(s.len() >= 4 && s.iter().all(|q| q.y >= 0.0 && q.y <= 4.0));
    }

    #[test]
    fn rows_widened_for_pull_are_still_one_section() {
        // A stem 1.6 mm wide, its rows 0.3 mm apart and widened 0.3 mm a
        // side for pull (as on a knit): the rows end past the outline, and
        // are joined all the same. (Each used to be a section of its own.)
        let stem = [vec![
            P::new(0.0, 0.0),
            P::new(16.0, 0.0),
            P::new(16.0, 40.0),
            P::new(0.0, 40.0),
        ]];
        let mut p = params();
        p.spacing = 3.0;
        p.pull = 3.0;
        let plain = tatami(&stem, FillRule::NonZero, &p);
        assert_eq!(plain.len(), 1);
        // With a shortest stitch longer than the rows are apart, every row
        // is still sewn from one side to the other.
        p.min_stitch = 4.0;
        let s = tatami(&stem, FillRule::NonZero, &p).remove(0);
        for k in 0..13 {
            let y = (k as f64 + 0.5) * 3.0;
            for x in [-3.0, 19.0] {
                assert!(
                    s.iter()
                        .any(|q| (q.x - x).abs() < 1e-6 && (q.y - y).abs() < 1e-6),
                    "row {k} reaches x = {x}"
                );
            }
        }
        assert!(s.windows(2).all(|w| w[0].dist(w[1]) >= 4.0 - 1e-9));
        // And the way from one pass to the next keeps to the stem's side.
        assert!(s.iter().all(|q| q.x >= -3.0 - 1e-6 && q.x <= 19.0 + 1e-6));
        assert!(
            s.windows(2)
                .filter(|w| (w[0].x - w[1].x).abs() < 1e-6)
                .all(|w| (w[0].y - w[1].y).abs() <= 9.0 + 1e-6),
            "no stitch up the side longer than three rows"
        );
    }

    #[test]
    fn rows_widened_for_pull_stop_short_of_a_slit_and_skip_a_neck() {
        // Two blocks side by side, a slit between: 0.2 mm wide, then 0.8.
        let block = |x0: f64, x1: f64| {
            vec![
                P::new(x0, 0.0),
                P::new(x1, 0.0),
                P::new(x1, 20.0),
                P::new(x0, 20.0),
            ]
        };
        let mut p = params();
        p.pull = 2.0;
        let ends = |slit: f64| -> (f64, f64) {
            let rings = [block(0.0, 50.0), block(50.0 + slit, 100.0)];
            let secs = tatami(&rings, FillRule::NonZero, &p);
            assert_eq!(secs.len(), 2, "slit {slit}: the sides stay apart");
            let left = secs
                .iter()
                .flatten()
                .filter(|q| q.x < 50.0 + slit * 0.5)
                .map(|q| q.x)
                .fold(f64::NEG_INFINITY, f64::max);
            let right = secs
                .iter()
                .flatten()
                .filter(|q| q.x > 50.0 + slit * 0.5)
                .map(|q| q.x)
                .fold(f64::INFINITY, f64::min);
            (left, right)
        };
        // Too narrow for both sides to widen: they keep to the outline.
        let (l, r) = ends(2.0);
        assert!(
            (l - 50.0).abs() < 1e-6 && (r - 52.0).abs() < 1e-6,
            "{l} {r}"
        );
        // Room enough: a full pull a side, a pull's width of cloth between.
        let (l, r) = ends(8.0);
        assert!(
            (l - 52.0).abs() < 1e-6 && (r - 56.0).abs() < 1e-6,
            "{l} {r}"
        );
        // And a strip narrower than a row may be isn't made sewable by
        // widening it: 0.6 mm, rows 2 mm apart (1 mm the shortest).
        p.spacing = 20.0;
        let strip = [vec![
            P::new(0.0, 0.0),
            P::new(6.0, 0.0),
            P::new(6.0, 200.0),
            P::new(0.0, 200.0),
        ]];
        assert!(tatami(&strip, FillRule::NonZero, &p).is_empty());
        p.pull = 0.0;
        p.spacing = 5.0;
        assert!(!tatami(&strip, FillRule::NonZero, &p).is_empty());
    }

    #[test]
    fn square_is_one_section_with_short_stitches() {
        let secs = tatami(&[square(0.0, 0.0, 100.0)], FillRule::NonZero, &params());
        assert_eq!(secs.len(), 1);
        let s = &secs[0];
        assert!(s.windows(2).all(|w| w[0].dist(w[1]) <= 30.0 + 1e-6));
        assert!(
            s.iter()
                .all(|p| p.x >= -1e-6 && p.x <= 100.0 + 1e-6 && p.y >= 0.0 && p.y <= 100.0)
        );
        // 40 rows at 0.25 mm in a 10 mm square.
        assert_eq!(
            s.iter()
                .filter(|p| p.x.abs() < 1e-6 || (p.x - 100.0).abs() < 1e-6)
                .count(),
            80
        );
    }

    #[test]
    fn hole_splits_into_sections_and_respects_evenodd() {
        let rings = vec![square(0.0, 0.0, 100.0), square(30.0, 30.0, 40.0)];
        let secs = tatami(&rings, FillRule::EvenOdd, &params());
        assert_eq!(secs.len(), 4, "top, left, right, bottom around the hole");
        for s in &secs {
            for p in s {
                assert!(
                    !(p.x > 31.0 && p.x < 69.0 && p.y > 31.0 && p.y < 69.0),
                    "stitch inside hole: {p:?}"
                );
            }
        }
    }

    #[test]
    fn angle_rotates_rows() {
        let mut p = params();
        p.angle = std::f64::consts::FRAC_PI_2;
        let secs = tatami(&[square(0.0, 0.0, 100.0)], FillRule::NonZero, &p);
        // Vertical rows: long runs keep x constant.
        let s = &secs[0];
        assert!(
            s.windows(2)
                .filter(|w| (w[0].x - w[1].x).abs() < 1e-6)
                .count()
                > s.len() / 2
        );
    }

    #[test]
    fn closest_join_waist_split_exits_at_interior_side() {
        let mut p = params();
        p.spacing = 4.0;
        let rect = vec![
            P::new(0.0, 0.0),
            P::new(60.0, 0.0),
            P::new(60.0, 100.0),
            P::new(0.0, 100.0),
        ];
        let target = P::new(60.0, 50.0);
        p.exit_target = Some(target);
        let secs = tatami(&[rect.clone()], FillRule::NonZero, &p);
        assert_eq!(secs.len(), 2, "waist exit splits into two halves");
        let last = *secs[1].last().unwrap();
        assert!(
            last.dist(target) <= p.spacing,
            "second half should exit right at the waist target: last={last:?}"
        );
        // Also works with alternating passes (`min_stitch > spacing`, e.g. Brother M370M).
        let mut p_skip2 = p;
        p_skip2.spacing = 3.8;
        p_skip2.min_stitch = 4.0;
        let secs2 = tatami(&[rect], FillRule::NonZero, &p_skip2);
        assert_eq!(secs2.len(), 2, "skip=2 waist exit splits into two halves");
        let last2 = *secs2[1].last().unwrap();
        assert!(
            last2.dist(target) <= p_skip2.spacing * 2.0,
            "skip=2 second half should exit right at the waist target: last={last2:?}"
        );
    }

    #[test]
    fn two_pass_entry_enters_at_interior_side_with_single_continuous_run() {
        let mut p = params();
        p.spacing = 4.0;
        let rect = vec![
            P::new(0.0, 0.0),
            P::new(60.0, 0.0),
            P::new(60.0, 100.0),
            P::new(0.0, 100.0),
        ];
        let target = P::new(0.0, 50.0);
        p.entry_target = Some(target);
        let secs = tatami(&[rect.clone()], FillRule::NonZero, &p);
        assert_eq!(secs.len(), 1, "two-pass buried-spine entry stays one continuous run");
        let first = *secs[0].first().unwrap();
        assert!(
            first.dist(target) <= p.spacing,
            "fill should enter right at the waist target: first={first:?}"
        );
        assert!(
            secs[0].iter().all(|q| q.x >= -1e-6 && q.x <= 60.0 + 1e-6 && q.y >= 0.0 && q.y <= 100.0),
            "all stitches including buried spine must stay inside the shape"
        );
        assert!(
            secs[0].windows(2).all(|w| w[0].dist(w[1]) <= p.len + 1e-6),
            "no stitch step may exceed max stitch length"
        );
        // Also verify skip=2 alternating passes
        let mut p_skip2 = p;
        p_skip2.spacing = 3.8;
        p_skip2.min_stitch = 4.0;
        let secs2 = tatami(&[rect], FillRule::NonZero, &p_skip2);
        assert_eq!(secs2.len(), 1, "skip=2 two-pass entry stays one continuous run");
        let first2 = *secs2[0].first().unwrap();
        assert!(
            first2.dist(target) <= p_skip2.spacing * 2.0,
            "skip=2 fill should enter right at waist target: first={first2:?}"
        );
    }
}

#[cfg(test)]
mod circle_tests {
    use super::*;

    #[test]
    fn circle_fill_stays_inside_as_one_section() {
        let ring: Polyline = (0..200)
            .map(|i| {
                let a = i as f64 / 200.0 * std::f64::consts::TAU;
                P::new(56.4 * a.cos(), 56.4 * a.sin())
            })
            .collect();
        let p = FillParams {
            angle: (-30f64).to_radians(),
            spacing: 2.5,
            len: 30.0,
            inset: 0.0,
            pull: 0.0,
            stagger: 4,
            bottom_up: false,
            min_stitch: 0.0,
            origin: P::default(),
            pattern: None,
            entry_target: None,
            exit_target: None,
            feather: 0.0,
        };
        let secs = tatami(&[ring], FillRule::NonZero, &p);
        assert_eq!(secs.len(), 1);
        assert!(secs[0].iter().all(|q| q.len() <= 56.5));
        assert!(secs[0].windows(2).all(|w| w[0].dist(w[1]) <= 30.0 + 1e-6));
    }
}
