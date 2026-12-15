//! Cut-first routing between fills in the same thread block.
use super::{
    Design, FillRoute, Kind, LAYERED, PlanCache, PlanOptions, Shape, TravelHow, coverage,
    object_gap, plan_cached,
};
use crate::geom::{Bounds, P, Polyline, point_inside, polyline_length};
use std::collections::HashMap;
use std::sync::Arc;

const MAX_REGIONS: usize = 16;

#[derive(Clone, Copy)]
enum PortChange {
    Keep,
    Reverse(usize),
    Rotate(usize),
}

/// These transformations retain every original needle segment. Most
/// leave the other end of the region in its previous position.
fn ports(route: &FillRoute, entrance: bool) -> Vec<(P, PortChange)> {
    let mut result = vec![(
        if entrance { route.entry } else { route.exit }.unwrap(),
        PortChange::Keep,
    )];
    let groups = &route.groups;
    let group = if entrance {
        groups.iter().find(|(_, g)| !g.is_empty())
    } else {
        groups.iter().rfind(|(_, g)| !g.is_empty())
    };
    let Some((_, group)) = group else {
        return result;
    };
    let boundary = if entrance {
        &group[0]
    } else {
        group.last().unwrap()
    };
    if boundary.len() > 2 && boundary.first() == boundary.last() {
        result.extend(
            boundary[1..boundary.len() - 1]
                .iter()
                .enumerate()
                .map(|(i, &p)| (p, PortChange::Rotate(i + 1))),
        );
    }
    for n in 1..=group.len().saturating_sub(1).max(1) {
        let p = if entrance {
            group[n - 1].last().copied()
        } else {
            group[group.len() - n].first().copied()
        };
        if let Some(p) = p {
            result.push((p, PortChange::Reverse(n)));
        }
    }
    result
}

fn change_port(route: &Arc<FillRoute>, entrance: bool, change: PortChange) -> Arc<FillRoute> {
    if matches!(change, PortChange::Keep) {
        return route.clone();
    }
    let mut result = (**route).clone();
    let groups = &mut result.groups;
    let (_, group) = if entrance {
        groups.iter_mut().find(|(_, g)| !g.is_empty())
    } else {
        groups.iter_mut().rfind(|(_, g)| !g.is_empty())
    }
    .unwrap();
    match change {
        PortChange::Keep => unreachable!(),
        PortChange::Rotate(at) => {
            let piece = if entrance {
                &mut group[0]
            } else {
                group.last_mut().unwrap()
            };
            *piece = super::rotate_ring(piece, at);
        }
        PortChange::Reverse(n) => {
            let len = group.len();
            let pieces = if entrance {
                &mut group[..n]
            } else {
                &mut group[len - n..]
            };
            pieces.reverse();
            for piece in pieces {
                piece.reverse();
            }
        }
    }
    result.entry = groups
        .iter()
        .find_map(|(_, g)| g.first().and_then(|p| p.first()).copied());
    result.exit = groups
        .iter()
        .rev()
        .find_map(|(_, g)| g.last().and_then(|p| p.last()).copied());
    Arc::new(result)
}

type PairedPorts = [(usize, Arc<FillRoute>); 2];

fn cross_cuts(design: &Design) -> std::collections::BTreeSet<(usize, usize)> {
    let mut cuts = std::collections::BTreeSet::new();
    for (block, spans) in design.blocks.iter().zip(&design.stitch_shapes) {
        for (run, pair) in block.runs.iter().skip(1).zip(spans.windows(2)) {
            if run.trim_before
                && let (Some(&(_, a)), Some(&(_, b))) = (pair[0].last(), pair[1].first())
                && a != b
            {
                cuts.insert((a, b));
            }
        }
    }
    cuts
}

/// Replace one cut between runs with continuous stitches. Shift existing
/// ownership and travel offsets onto the joined run.
fn join_runs(
    design: &mut Design,
    bi: usize,
    ri: usize,
    shape: usize,
    path: Polyline,
    how: TravelHow,
) {
    let runs = &mut design.blocks[bi].runs;
    let incoming = runs.remove(ri);
    let previous = &mut runs[ri - 1].pts;
    let from = previous.len() - 1;
    previous.extend(path);
    let to = previous.len() - 1;
    previous.extend(incoming.pts.into_iter().skip(1));

    let spans = &mut design.stitch_shapes[bi];
    let incoming = spans.remove(ri);
    spans[ri - 1].push((from + 1, shape));
    spans[ri - 1].extend(
        incoming
            .into_iter()
            .skip(1)
            .map(|(k, owner)| (to + k, owner)),
    );
    for travel in design
        .travels
        .iter_mut()
        .filter(|travel| travel.block == bi)
    {
        if travel.run == ri {
            travel.from += to;
            travel.to += to;
        }
        if travel.run >= ri {
            travel.run -= 1;
        }
    }
    design.travels.push(super::Travel {
        how,
        shape,
        block: bi,
        run: ri - 1,
        from,
        to,
    });
}

/// Exact closest pair of boundary points `(p_a, p_b, dist)` between two shapes'
/// outlines (used by Wilcom-style Closest Join to place fill waist exits).
fn closest_boundary_pair(
    a: &crate::svg::Geometry,
    b: &crate::svg::Geometry,
) -> Option<(P, P, f64)> {
    fn polylines(g: &crate::svg::Geometry) -> Vec<(&[P], bool)> {
        match g {
            crate::svg::Geometry::Fill { rings, .. } => {
                rings.iter().map(|r| (r.as_slice(), true)).collect()
            }
            crate::svg::Geometry::Stroke { lines, .. } => lines
                .iter()
                .map(|(pts, closed)| (pts.as_slice(), *closed))
                .collect(),
        }
    }
    let proj_seg = |p: P, s0: P, s1: P| -> P {
        let d = s1 - s0;
        let len2 = d.x * d.x + d.y * d.y;
        if len2 <= 1e-12 {
            return s0;
        }
        let t = (((p.x - s0.x) * d.x + (p.y - s0.y) * d.y) / len2).clamp(0.0, 1.0);
        s0.lerp(s1, t)
    };
    let segs_of = |lines: &[(&[P], bool)]| -> Vec<(P, P)> {
        let mut out = Vec::new();
        for &(pts, closed) in lines {
            if pts.len() < 2 {
                continue;
            }
            for w in pts.windows(2) {
                out.push((w[0], w[1]));
            }
            if closed && pts.len() >= 3 {
                out.push((*pts.last().unwrap(), pts[0]));
            }
        }
        out
    };
    let la = polylines(a);
    let lb = polylines(b);
    let sa = segs_of(&la);
    let sb = segs_of(&lb);
    if sa.is_empty() || sb.is_empty() {
        return None;
    }
    let mut best: Option<(P, P, f64)> = None;
    let mut consider = |pa: P, pb: P| {
        let d = pa.dist(pb);
        if best.is_none_or(|(_, _, bd)| d < bd) {
            best = Some((pa, pb, d));
        }
    };
    for &(pts, _) in &la {
        for &pa in pts {
            for &(s0, s1) in &sb {
                consider(pa, proj_seg(pa, s0, s1));
            }
        }
    }
    for &(pts, _) in &lb {
        for &pb in pts {
            for &(s0, s1) in &sa {
                consider(proj_seg(pb, s0, s1), pb);
            }
        }
    }
    best
}

/// Revisit same-thread cuts after the fill plans are fixed. A running
/// stitch can lie on an earlier fill of this thread or beneath a later
/// dense fill. Searching their union can reach past the immediate neighbors.
fn repair_cross_region_cuts(
    mut best: Design,
    shapes: &[Shape],
    options: &PlanOptions,
    movable: impl Fn(usize) -> bool,
    acceptable: impl Fn(&Design, &Design) -> bool,
) -> Design {
    let geometry = super::effective_geometry(shapes, &best.sew_order, options);
    let cover: Vec<_> = shapes
        .iter()
        .zip(geometry)
        .enumerate()
        .map(|(i, (shape, geometry))| {
            let dense = match shape.params.kind.unwrap_or(Kind::Fill) {
                Kind::Fill => shape.params.fill_spacing(&options.fabric) <= super::HIDING_SPACING,
                Kind::Satin => shape.params.satin_spacing(&options.fabric) <= super::HIDING_SPACING,
                _ => false,
            };
            if best.per_shape[i] == 0
                || !dense
                || shape
                    .params
                    .colors
                    .as_ref()
                    .is_some_and(|colors| colors.len() > 1)
            {
                return None;
            }
            let mut effective = shape.clone();
            effective.geometry = geometry;
            coverage(&effective)
        })
        .collect();
    let corridors: Vec<_> = shapes
        .iter()
        .enumerate()
        .map(|(i, shape)| {
            if best.per_shape[i] > 0 && shape.params.kind == Some(Kind::Satin) {
                super::satin_corridor::Corridor::for_shape(shape)
            } else {
                Vec::new()
            }
        })
        .collect();
    let edge_rails: Vec<_> = shapes
        .iter()
        .enumerate()
        .map(|(i, shape)| {
            if best.per_shape[i] > 0
                && shape.params.kind.unwrap_or(Kind::Fill) == Kind::Fill
                && let Some((rings, rule)) = cover[i].as_ref()
            {
                super::edge_walk::EdgeRails::from_area_with_feather(
                    rings,
                    *rule,
                    shape.params.fill_feather() * 10.0,
                )
            } else {
                None
            }
        })
        .collect();
    for bi in (0..best.blocks.len()).rev() {
        if best.blocks[bi].runs.len() < 2 {
            continue;
        }
        let mut bounds = Bounds::empty();
        let parts: Vec<_> = best.block_shapes[bi..]
            .iter()
            .flatten()
            .filter_map(|&i| {
                let (rings, rule) = cover[i].as_ref()?;
                for &p in rings.iter().flatten() {
                    bounds.add(p);
                }
                Some((rings.as_slice(), *rule))
            })
            .collect();
        let zone = crate::route::Zone::new(&parts, bounds);
        let fine_zone = std::cell::OnceCell::new();
        for ri in (1..best.blocks[bi].runs.len()).rev() {
            let runs = &best.blocks[bi].runs;
            if !runs[ri].trim_before {
                continue;
            }
            let spans = &best.stitch_shapes[bi];
            let (Some(&(_, a)), Some(&(0, b))) = (spans[ri - 1].last(), spans[ri].first()) else {
                continue;
            };
            if a == b || !movable(a) || !movable(b) {
                continue;
            }
            let from = *runs[ri - 1].pts.last().unwrap();
            let to = runs[ri].pts[0];
            if from.dist(to) > options.retrace_limit {
                continue;
            }
            let guide = |a, b| {
                zone.as_ref()?
                    .route_from(a, b, options.retrace_limit, options.max_jump_no_trim)
            };
            let paths = [
                guide(from, to),
                guide(to, from).map(|mut path| {
                    path.pop();
                    path.reverse();
                    path.push(to);
                    path
                }),
            ];
            let mixed = || {
                super::sewn_graph::mixed(
                    &runs[..ri],
                    from,
                    to,
                    options.retrace_limit,
                    options.min_stitch,
                    zone.as_ref(),
                    options.max_jump_no_trim,
                )
            };
            let multi = || {
                zone.as_ref()?
                    .route_multi(from, to, options.retrace_limit, options.max_jump_no_trim)
            };
            let fine = || {
                zone.as_ref()?;
                fine_zone
                    .get_or_init(|| crate::route::Zone::fine(&parts, bounds))
                    .as_ref()?
                    .route(from, to, options.retrace_limit)
            };
            let satin = || {
                // Only a column sewn AFTER the incoming object can hide
                // this connection. A used border is not future cover.
                let z = zone.as_ref()?;
                let later = best.sew_order.iter().position(|&i| i == b)?;
                // A future satin border/midrib (`sew_order[later + 1..]`) completely
                // buries the running stitch underneath itself, so it can safely serve
                // as a ring-road around deep lobe clefts up to 60 mm with 0 exposed travel.
                let corridor_limit = options.retrace_limit.max(600.0);
                best.sew_order[later + 1..]
                    .iter()
                    .flat_map(|&i| &corridors[i])
                    .filter_map(|line| {
                        line.route(
                            z,
                            from,
                            to,
                            corridor_limit,
                            options.max_jump_no_trim,
                        )
                    })
                    .min_by(|a, b| {
                        (from.dist(a[0]) + polyline_length(a))
                            .total_cmp(&(from.dist(b[0]) + polyline_length(b)))
                    })
            };
            // Tier 3b: Inset edge-walk along an already-sewn SAME-COLOR fill's
            // 0.25 mm-inset perimeter (low added thread, camouflaged in border).
            let same_color_fill_edge = || {
                let b_pos = best.block_shapes[bi].iter().position(|&i| i == b)?;
                best.block_shapes[bi][..b_pos]
                    .iter()
                    .filter_map(|&i| edge_rails[i].as_ref())
                    .filter_map(|rails| {
                        rails.route(from, to, options.retrace_limit, options.max_jump_no_trim)
                    })
                    .min_by(|a, b| {
                        (from.dist(a[0]) + polyline_length(a))
                            .total_cmp(&(from.dist(b[0]) + polyline_length(b)))
                    })
            };
            // Tier 3c: Unified multi-hop bridge chaining already-sewn same-color
            // fill inset edges + buried future cover `zone`.
            let unified_bridge = || {
                let b_pos = best.block_shapes[bi].iter().position(|&i| i == b)?;
                let fills: Vec<_> = best.block_shapes[bi][..b_pos]
                    .iter()
                    .filter_map(|&i| edge_rails[i].as_ref())
                    .collect();
                super::edge_walk::multi_hop_bridge(
                    &fills,
                    zone.as_ref(),
                    from,
                    to,
                    options.retrace_limit,
                    options.max_jump_no_trim,
                )
            };
            // Tier 4 (LAST RESORT): Invisible satin-mimicking sparse zigzag return
            // along an already-sewn SAME-COLOR satin column (only used when Tier 1–3
            // including Auto-Branching cannot avoid the cut).
            let same_color_satin_retrace = || {
                let b_pos = best.block_shapes[bi].iter().position(|&i| i == b)?;
                best.block_shapes[bi][..b_pos]
                    .iter()
                    .flat_map(|&i| &corridors[i])
                    .filter_map(|line| {
                        line.route_spine(
                            zone.as_ref(),
                            from,
                            to,
                            options.retrace_limit,
                            options.max_jump_no_trim,
                        )
                    })
                    .min_by(|a, b| {
                        (from.dist(a[0]) + polyline_length(a))
                            .total_cmp(&(from.dist(b[0]) + polyline_length(b)))
                    })
            };
            // Strict priority order: least extra thread & buried cover first,
            // camouflaged edge/run retrace next, sparse satin return last.
            let mut paths = paths
                .into_iter()
                .zip(["grid", "reverse grid"])
                .map(|(p, m)| (p, m, TravelHow::Under))
                .chain(std::iter::once_with(|| {
                    (multi(), "multiple hops", TravelHow::Under)
                }))
                .chain(std::iter::once_with(|| {
                    (satin(), "satin centerline", TravelHow::Under)
                }))
                .chain(std::iter::once_with(|| {
                    (fine(), "fine grid", TravelHow::Under)
                }))
                .chain(std::iter::once_with(|| match mixed() {
                    Some((p, how)) => (Some(p), "sewn graph", how),
                    None => (None, "sewn graph", TravelHow::Under),
                }))
                .chain(std::iter::once_with(|| {
                    (
                        same_color_fill_edge(),
                        "fill inset edge-walk",
                        TravelHow::Retrace,
                    )
                }))
                .chain(std::iter::once_with(|| {
                    (
                        unified_bridge(),
                        "unified multi-hop bridge",
                        TravelHow::Retrace,
                    )
                }))
                .chain(std::iter::once_with(|| {
                    (
                        same_color_satin_retrace(),
                        "satin sparse-zigzag return",
                        TravelHow::Retrace,
                    )
                }))
                .filter_map(|(path, method, how)| path.map(|p| (p, method, how)))
                .peekable();
            if paths.peek().is_none() {
                continue;
            }
            let previous_visibility = visible_per_shape(&best, shapes.len());
            for (path, method, how) in paths {
                let mut full = vec![from];
                full.extend(path);
                super::dedupe(&mut full, options.min_stitch);
                if full.len() < 2 {
                    continue;
                }
                let mut candidate = best.clone();
                join_runs(&mut candidate, bi, ri, b, full.split_off(1), how);
                if acceptable(&candidate, &best)
                    && visible_per_shape(&candidate, shapes.len())
                        .iter()
                        .zip(&previous_visibility)
                        .all(|(&(p, r), &(old_p, old_r))| p <= old_p && r <= old_r)
                    && {
                        let earlier = crate::checks::machine_issues(&best, options);
                        crate::checks::machine_issues(&candidate, options)
                            .iter()
                            .all(|issue| earlier.contains(issue))
                    }
                {
                    eprintln!(
                        "cross-region detour {} -> {}: joined ({method})",
                        shapes[a].id, shapes[b].id
                    );
                    best = candidate;
                    break;
                }
            }
        }
    }
    best
}

fn preserves_joins(
    old: &std::collections::BTreeSet<(usize, usize)>,
    trial: &std::collections::BTreeSet<(usize, usize)>,
    target: (usize, usize),
) -> bool {
    old.contains(&target) && !trial.contains(&target) && trial.is_subset(old)
}

fn apply_modes(opt: &mut PlanOptions, from: usize, block: &[(usize, Arc<FillRoute>)]) {
    let order = opt.region_order.as_mut().unwrap();
    for (position, (i, route)) in block.iter().enumerate() {
        order[from + position] = *i;
        opt.fixed_fill_routes[*i] = Some(route.clone());
    }
}

fn paired_ports(
    best: &Design,
    shapes: &[Shape],
    options: &PlanOptions,
    movable: impl Fn(usize) -> bool,
) -> Vec<PairedPorts> {
    let order = &best.sew_order;
    let footprints: Vec<_> = shapes
        .iter()
        .enumerate()
        .map(|(i, shape)| {
            (!shape.params.hidden() && !best.covered[i])
                .then(|| coverage(shape))
                .flatten()
        })
        .collect();
    let mut result = Vec::new();
    for (block, spans) in best.blocks.iter().zip(&best.stitch_shapes) {
        for (run, owner) in block.runs.iter().skip(1).zip(spans.windows(2)) {
            if !run.trim_before {
                continue;
            }
            let (Some(&(_, a)), Some(&(_, b))) = (owner[0].last(), owner[1].first()) else {
                continue;
            };
            if a == b || !movable(a) || !movable(b) {
                continue;
            }
            let (Some(Some(source)), Some(Some(target))) =
                (best.fill_routes.get(a), best.fill_routes.get(b))
            else {
                continue;
            };
            let Some(pos) = order.iter().position(|&i| i == b) else {
                continue;
            };
            let later: Vec<_> = order[pos..]
                .iter()
                .filter_map(|&i| footprints[i].as_ref())
                .map(|(rings, rule)| (rings.as_slice(), *rule))
                .collect();
            let mut bounds = Bounds::empty();
            for &p in later.iter().flat_map(|(rings, _)| rings.iter().flatten()) {
                bounds.add(p);
            }
            let zone = crate::route::Zone::new(&later, bounds);
            let enters = ports(target, true);
            let mut pairs: Vec<_> = ports(source, false)
                .into_iter()
                .flat_map(|(p, a)| {
                    enters.iter().filter_map(move |&(q, b)| {
                        let gap = p.dist(q);
                        (gap <= options.retrace_limit
                            && !(matches!(a, PortChange::Keep) && matches!(b, PortChange::Keep)))
                        .then_some((gap, p, q, a, b))
                    })
                })
                .collect();
            pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut tested = Vec::<(P, P)>::new();
            let mut choices = Vec::new();
            for (gap, p, q, change_a, change_b) in pairs {
                if tested
                    .iter()
                    .any(|&(x, y)| x.dist(p) < options.min_stitch && y.dist(q) < options.min_stitch)
                {
                    continue;
                }
                if tested.len() == 32 {
                    break;
                }
                tested.push((p, q));
                let cost = if gap <= options.max_jump_no_trim {
                    gap
                } else if let Some(mut path) = zone.as_ref().and_then(|z| {
                    z.route_from(p, q, options.retrace_limit, options.max_jump_no_trim)
                }) {
                    path.insert(0, p);
                    polyline_length(&path)
                } else {
                    continue;
                };
                choices.push((cost, change_a, change_b));
            }
            choices.sort_by(|a, b| a.0.total_cmp(&b.0));
            result.extend(choices.into_iter().take(2).map(|(_, out, entry)| {
                [
                    (a, change_port(source, false, out)),
                    (b, change_port(target, true, entry)),
                ]
            }));
        }
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Cost {
    cuts: usize,
    length: usize,
}

impl Cost {
    fn add(self, other: Self) -> Self {
        Self {
            cuts: self.cuts + other.cuts,
            length: self.length + other.length,
        }
    }
}

/// Solve a directed open tour with precedence constraints. A bitset records
/// which regions are already sewn. A transition pays for a cut before it pays
/// for distance, and a region can only follow its required predecessors.
fn tour(predecessors: &[usize], edges: &[Vec<Cost>]) -> Option<Vec<usize>> {
    let n = predecessors.len();
    let full = (1usize << n) - 1;
    let mut states = vec![None; (full + 1) * n];
    for (i, &before) in predecessors.iter().enumerate() {
        if before == 0 {
            states[(1 << i) * n + i] = Some((Cost { cuts: 0, length: 0 }, n));
        }
    }
    for done in 1..full {
        for last in 0..n {
            let Some((cost, _)) = states[done * n + last] else {
                continue;
            };
            for (next, &before) in predecessors.iter().enumerate() {
                let bit = 1 << next;
                if done & bit != 0 || before & !done != 0 {
                    continue;
                }
                let next_cost = cost.add(edges[last][next]);
                let slot = &mut states[(done | bit) * n + next];
                if slot.is_none_or(|(cost, _)| next_cost < cost) {
                    *slot = Some((next_cost, last));
                }
            }
        }
    }
    let mut last = (0..n)
        .filter_map(|i| states[full * n + i].map(|(cost, _)| (cost, i)))
        .min()?
        .1;
    let mut done = full;
    let mut result = Vec::with_capacity(n);
    while done != 0 {
        result.push(last);
        let (_, previous) = states[done * n + last]?;
        done &= !(1 << last);
        last = previous;
    }
    result.reverse();
    Some(result)
}

fn visible_per_shape(design: &Design, count: usize) -> Vec<(usize, usize)> {
    let mut result = vec![(0, 0); count];
    for e in crate::checks::exposed_travel(design) {
        if e.rows >= crate::checks::EXPOSED_ROWS
            && e.how != TravelHow::Open
            && let Some((paths, rows)) = result.get_mut(e.shape)
        {
            *paths += 1;
            *rows += e.rows;
        }
    }
    result
}

#[derive(Clone)]
struct Mode {
    route: Arc<FillRoute>,
    cuts: usize,
}

fn remember_modes(design: &Design, baseline: &[(usize, usize)], samples: &mut [Vec<Mode>]) {
    if design.fill_routes.is_empty() {
        return;
    }
    let counts = design.internal_trim_counts();
    let visible = visible_per_shape(design, samples.len());
    for (i, route) in design.fill_routes.iter().enumerate() {
        let Some(route) = route else { continue };
        if visible[i].0 > baseline[i].0 || visible[i].1 > baseline[i].1 {
            continue;
        }
        let mode = Mode {
            route: route.clone(),
            cuts: counts[i],
        };
        if let Some(old) = samples[i].iter_mut().find(|old| {
            old.route.entry == route.entry
                && old.route.exit == route.exit
                && old.route.geometry == route.geometry
        }) {
            if mode.cuts < old.cuts {
                *old = mode;
            }
        } else {
            samples[i].push(mode);
        }
    }
}

struct Connection {
    gap: usize,
    route: Option<(usize, Vec<usize>)>,
}

impl Connection {
    fn cost(&self, sewn: usize) -> Cost {
        if let Some((length, needs)) = &self.route
            && needs.iter().all(|mask| mask & !sewn != 0)
        {
            return Cost {
                cuts: 0,
                length: *length,
            };
        }
        Cost {
            cuts: 1,
            length: self.gap,
        }
    }
}

/// Open route with one mode per object. The subset state also determines
/// whether the chosen connector still has cover from future fills.
fn mode_tour(
    predecessors: &[usize],
    modes: &[(usize, &Mode)],
    edges: &[Vec<Connection>],
) -> Option<Vec<usize>> {
    let n = modes.len();
    let full = (1usize << predecessors.len()) - 1;
    let mut states = vec![None; (full + 1) * n];
    for (i, &(region, mode)) in modes.iter().enumerate() {
        if predecessors[region] == 0 {
            states[(1 << region) * n + i] = Some((
                Cost {
                    cuts: mode.cuts,
                    length: 0,
                },
                n,
            ));
        }
    }
    for sewn in 1..full {
        for last in 0..n {
            let Some((cost, _)) = states[sewn * n + last] else {
                continue;
            };
            for (next, &(region, mode)) in modes.iter().enumerate() {
                let bit = 1 << region;
                if sewn & bit != 0 || predecessors[region] & !sewn != 0 {
                    continue;
                }
                let mut cost = cost.add(edges[last][next].cost(sewn));
                cost.cuts += mode.cuts;
                let slot = &mut states[(sewn | bit) * n + next];
                if slot.is_none_or(|(old, _)| cost < old) {
                    *slot = Some((cost, last));
                }
            }
        }
    }
    let mut last = (0..n)
        .filter_map(|i| states[full * n + i].map(|(cost, _)| (cost, i)))
        .min()?
        .1;
    let mut sewn = full;
    let mut result = Vec::new();
    while sewn != 0 {
        result.push(last);
        let (_, previous) = states[sewn * n + last]?;
        sewn &= !(1 << modes[last].0);
        last = previous;
    }
    result.reverse();
    Some(result)
}

fn mode_proposals(
    design: &Design,
    shapes: &[Shape],
    options: &PlanOptions,
    samples: &[Vec<Mode>],
    movable: impl Fn(usize) -> bool,
) -> Vec<(usize, Vec<(usize, Arc<FillRoute>)>)> {
    let counts = design.internal_trim_counts();
    let order = &design.sew_order;
    let footprints: Vec<_> = shapes
        .iter()
        .enumerate()
        .map(|(i, shape)| {
            (!shape.params.hidden() && !design.covered[i])
                .then(|| coverage(shape))
                .flatten()
        })
        .collect();
    let bounds: Vec<_> = shapes
        .iter()
        .map(|s| super::geometry_bounds(&s.geometry))
        .collect();
    let mut proposals = Vec::new();
    let mut start = 0;
    while start < order.len() {
        let first = order[start];
        if !movable(first) || design.fill_routes.get(first).and_then(Option::as_ref).is_none() {
            start += 1;
            continue;
        }
        let color = shapes[first].color;
        let end = (start + 1..order.len())
            .find(|&p| {
                let i = order[p];
                shapes[i].color != color
                    || !movable(i)
                    || design.fill_routes.get(i).and_then(Option::as_ref).is_none()
            })
            .unwrap_or(order.len());
        let block = &order[start..end];
        let from = start;
        start = end;
        if !(2..=MAX_REGIONS).contains(&block.len()) {
            continue;
        }
        let mut lists = Vec::new();
        for &i in block {
            let current = design.fill_routes[i].as_ref().unwrap();
            let mut modes = vec![Mode {
                route: current.clone(),
                cuts: counts[i],
            }];
            for other in samples[i].iter().rev() {
                if other.route.geometry == current.geometry
                    && !modes.iter().any(|m| {
                        m.route.entry == other.route.entry
                            && m.route.exit == other.route.exit
                            && m.cuts <= other.cuts
                    })
                {
                    modes.push(other.clone());
                    if modes.len() == 4 {
                        break;
                    }
                }
            }
            lists.push(modes);
        }
        let modes: Vec<_> = lists
            .iter()
            .enumerate()
            .flat_map(|(i, list)| list.iter().map(move |m| (i, m)))
            .collect();
        let mut before = vec![0; block.len()];
        for (j, &b) in block.iter().enumerate() {
            for (i, &a) in block[..j].iter().enumerate() {
                if super::box_gap(&bounds[a], &bounds[b]) <= LAYERED
                    && object_gap(&shapes[a].geometry, &shapes[b].geometry) <= LAYERED
                {
                    before[j] |= 1 << i;
                }
            }
        }
        // Preserve the interface with an adjoining fixed shape in this thread.
        if from > 0 && shapes[order[from - 1]].color == color {
            for b in &mut before[1..] {
                *b |= 1;
            }
        }
        if end < order.len() && shapes[order[end]].color == color {
            let last = block.len() - 1;
            before[last] |= (1 << last) - 1;
        }
        let ground = |ids: &[usize]| {
            ids.iter()
                .filter_map(|&i| footprints[i].as_ref())
                .map(|(rings, rule)| (rings.as_slice(), *rule))
                .collect::<Vec<_>>()
        };
        let all = ground(&order[from..]);
        let covered_by = |i: usize| {
            footprints[i].as_ref().map(|(rings, rule)| {
                let mut bounds = Bounds::empty();
                for &p in rings.iter().flatten() {
                    bounds.add(p);
                }
                (bounds, rings.as_slice(), *rule)
            })
        };
        let suffix = order[end..]
            .iter()
            .filter_map(|&i| covered_by(i))
            .collect::<Vec<_>>();
        let local = block.iter().map(|&i| covered_by(i)).collect::<Vec<_>>();
        let hides =
            |(bounds, rings, rule): (Bounds, &[crate::geom::Polyline], crate::geom::FillRule),
             q: P| {
                q.x >= bounds.min.x
                    && q.x <= bounds.max.x
                    && q.y >= bounds.min.y
                    && q.y <= bounds.max.y
                    && point_inside(rings, rule, q)
            };
        let mut extent = Bounds::empty();
        for &p in all.iter().flat_map(|(rings, _)| rings.iter().flatten()) {
            extent.add(p);
        }
        let zone = crate::route::Zone::new(&all, extent);
        let connector = |a: P, b: P| {
            let gap = a.dist(b);
            let route = if gap <= options.max_jump_no_trim {
                Some((gap.round() as usize, Vec::new()))
            } else if gap <= options.travel_route {
                zone.as_ref()
                    .and_then(|z| {
                        z.route_from(a, b, options.travel_route, options.max_jump_no_trim)
                    })
                    .map(|mut path| {
                        path.insert(0, a);
                        let mut needs = Vec::new();
                        // The raster route already bounds open hops. For
                        // samples in the cover, track which unsewn fills
                        // must still cover the path.
                        for leg in path.windows(2) {
                            let n = (leg[0].dist(leg[1]) / 5.0).ceil().max(1.0) as usize;
                            for k in 0..n {
                                let q = leg[0].lerp(leg[1], (k as f64 + 0.5) / n as f64);
                                if suffix.iter().any(|&cover| hides(cover, q)) {
                                    continue;
                                }
                                let mask = local
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, f)| f.is_some_and(|cover| hides(cover, q)))
                                    .fold(0, |m, (i, _)| m | (1 << i));
                                if mask != 0 {
                                    needs.push(mask);
                                }
                            }
                        }
                        needs.sort_unstable();
                        needs.dedup();
                        (polyline_length(&path).round() as usize, needs)
                    })
            } else {
                None
            };
            Connection {
                gap: gap.round() as usize,
                route,
            }
        };
        let edges = modes
            .iter()
            .map(|&(i, a)| {
                modes
                    .iter()
                    .map(|&(j, b)| {
                        if i == j {
                            Connection {
                                gap: 0,
                                route: None,
                            }
                        } else {
                            connector(a.route.exit.unwrap(), b.route.entry.unwrap())
                        }
                    })
                    .collect()
            })
            .collect::<Vec<_>>();
        if let Some(tour) = mode_tour(&before, &modes, &edges) {
            let selected: Vec<_> = tour
                .into_iter()
                .map(|i| {
                    let (local, mode) = modes[i];
                    (block[local], mode.route.clone())
                })
                .collect();
            if selected.iter().zip(block).any(|((i, route), j)| {
                i != j || !Arc::ptr_eq(route, design.fill_routes[*i].as_ref().unwrap())
            }) {
                proposals.push((from, selected));
            }
        }
    }
    proposals
}

/// Build a graph from the entrances and exits in a real stitch plan. Its
/// suggested routes are estimates. Replay them through the ordinary planner
/// before accepting any change in order.
/// Rank legal line-color schedules before paying for full stitch replay.
fn color_schedule(shapes: &[Shape], order: &[usize], options: &PlanOptions) -> Option<Vec<usize>> {
    use crate::boolean::{self, PathOp};
    use crate::geom::FillRule;

    // Keep explicit commands and grouped columns in order. Uncommanded
    // fills, satin, and running objects can share a color schedule.
    let fills = order
        .iter()
        .take_while(|&&i| {
            let shape = &shapes[i];
            let p = &shape.params;
            let eligible = match p.kind.unwrap_or(Kind::Fill) {
                Kind::Fill => p.fill_spacing(&options.fabric) <= super::HIDING_SPACING,
                Kind::Satin => shape.groups.is_empty() && shape.joined.is_empty(),
                Kind::Run => true,
                _ => false,
            };
            eligible
                && !p.hidden()
                && !p.locked()
                && p.start.is_none()
                && p.end.is_none()
                && p.via.is_none()
                && p.trim_before != Some(true)
                && p.trim != Some(true)
                && (options.allow_reorder_ordered || p.order.is_none())
                && p.stop != Some(true)
                && p.colors.is_none()
        })
        .copied()
        .collect::<Vec<_>>();
    let blocks = fills
        .chunk_by(|&a, &b| shapes[a].color == shapes[b].color)
        .collect::<Vec<_>>();
    let n = blocks.len();
    if n < 2
        || order
            .get(fills.len())
            .is_some_and(|&i| shapes[i].params.via.is_some())
    {
        return None;
    }
    let repeated = blocks.iter().enumerate().any(|(i, a)| {
        blocks[..i]
            .iter()
            .any(|b| shapes[a[0]].color == shapes[b[0]].color)
    });
    if repeated {
        let ordered_shapes: Vec<_> = fills
            .iter()
            .map(|&i| {
                let mut shape = shapes[i].clone();
                if shape.params.kind == Some(Kind::Satin)
                    && let Some((rings, rule)) = coverage(&shape)
                {
                    shape.geometry = crate::svg::Geometry::Fill { rings, rule };
                }
                shape
            })
            .collect();
        let grouped: Vec<_> = super::grouped_by_color(&ordered_shapes)
            .into_iter()
            .map(|i| fills[i])
            .chain(order[fills.len()..].iter().copied())
            .collect();
        return (grouped != order).then_some(grouped);
    }
    if n > MAX_REGIONS {
        return None;
    }

    let regions: Vec<_> = blocks
        .iter()
        .map(|block| {
            let parts: Vec<_> = block.iter().filter_map(|&i| coverage(&shapes[i])).collect();
            boolean::union(&parts)
        })
        .collect();
    let mut dependencies = vec![0usize; n];
    for b in 1..n {
        for a in 0..b {
            let shared = boolean::pathfinder(
                &[
                    (regions[a].clone(), FillRule::EvenOdd),
                    (regions[b].clone(), FillRule::EvenOdd),
                ],
                PathOp::Intersect,
            );
            let area: f64 = shared.iter().map(|r| boolean::ring_area(r)).sum();
            // Adjacent SVG polygons can acquire tiny slivers in the
            // floating-point overlay. Keep genuine stacked fills ordered.
            let strokes_touch = blocks[a].iter().any(|&i| {
                blocks[b].iter().any(|&j| {
                    let (x, y) = (&shapes[i], &shapes[j]);
                    (x.params.kind == Some(Kind::Run) || y.params.kind == Some(Kind::Run))
                        && object_gap(&x.geometry, &y.geometry) <= LAYERED
                })
            });
            if area > 0.01 || strokes_touch {
                dependencies[b] |= 1 << a;
            }
        }
    }

    let buffered: Vec<_> = regions
        .iter()
        .map(|r| boolean::offset(r, FillRule::EvenOdd, options.max_jump_no_trim * 0.5))
        .collect();
    let later: Vec<_> = order[fills.len()..]
        .iter()
        .filter_map(|&i| {
            let shape = &shapes[i];
            let dense = match shape.params.kind.unwrap_or(Kind::Fill) {
                Kind::Fill => shape.params.fill_spacing(&options.fabric) <= super::HIDING_SPACING,
                Kind::Satin => true,
                _ => false,
            };
            (dense && !shape.params.hidden())
                .then(|| coverage(shape))
                .flatten()
        })
        .collect();
    let full = (1 << n) - 1;
    let mut memo = HashMap::<usize, Vec<usize>>::new();
    let mut component_cost = |remaining| {
        memo.entry(remaining)
            .or_insert_with(|| {
                let parts: Vec<_> = buffered
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| remaining & (1 << i) != 0)
                    .map(|(_, r)| (r.clone(), FillRule::EvenOdd))
                    .chain(later.iter().cloned())
                    .collect();
                let union = boolean::union(&parts);
                let components = boolean::parts(&union, FillRule::EvenOdd);
                (0..n)
                    .map(|i| {
                        components
                            .iter()
                            .filter(|part| {
                                regions[i]
                                    .iter()
                                    .any(|ring| point_inside(part, FillRule::EvenOdd, ring[0]))
                            })
                            .count()
                            .saturating_sub(1)
                    })
                    .collect()
            })
            .clone()
    };
    // Exact subset DP for small jobs. For more colors, retain only the
    // best partial schedules of each length, still respecting the DAG.
    let mut frontier = vec![(0, (0, 0, Vec::<usize>::new()))];
    for depth in 0..n {
        let mut next = HashMap::new();
        for (done, (cuts, displacement, prefix)) in frontier {
            let costs = component_cost(full ^ done);
            for i in 0..n {
                if done & (1 << i) != 0 || dependencies[i] & !done != 0 {
                    continue;
                }
                let mut schedule = prefix.clone();
                schedule.push(i);
                let score = (cuts + costs[i], displacement + i.abs_diff(depth), schedule);
                let entry = next.entry(done | (1 << i)).or_insert_with(|| score.clone());
                if score < *entry {
                    *entry = score;
                }
            }
        }
        frontier = next.into_iter().collect();
        frontier.sort_by(|a, b| a.1.cmp(&b.1));
        if n > 6 {
            frontier.truncate(8);
        }
    }
    let (_, (estimate, moved, schedule)) = frontier.into_iter().next()?;
    if moved == 0 {
        return None;
    }
    eprintln!("joint color schedule: {n} color blocks, estimated {estimate} component breaks");
    Some(
        schedule
            .iter()
            .flat_map(|&i| blocks[i].iter().copied())
            .chain(order[fills.len()..].iter().copied())
            .collect(),
    )
}

pub(super) fn optimize_joint(
    name: &str,
    shapes: &[Shape],
    options: &PlanOptions,
    baseline: Design,
) -> Design {
    let proposal =
        (options.retrace_limit > 0.0 && !options.hat_order && options.region_order.is_none())
            .then(|| color_schedule(shapes, &baseline.sew_order, options))
            .flatten();
    let incumbent = optimize(name, shapes, options, baseline, false);
    let Some(order) = proposal.filter(|_| incumbent.trim_count() > 0 || incumbent.blocks.len() > 1)
    else {
        return incumbent;
    };
    let mut trial = options.clone();
    trial.region_order = Some(order);
    let (mut base, eligible) = super::guarded_fill_graph(name, shapes, &trial);
    trial.fill_graph_objects = eligible;
    // A route from the original schedule is a candidate only after its
    // connections are replanned against the proposed cover order.
    let mut reuse = trial.clone();
    reuse.fixed_fill_routes.clone_from(&incumbent.fill_routes);
    reuse.travel_route = reuse.travel_route.max(reuse.retrace_limit);
    let replay = super::plan(name, shapes, &reuse);
    let seed_cost = |plan: &Design| {
        (
            plan.internal_trim_counts().iter().sum::<usize>(),
            plan.trim_count(),
        )
    };
    if seed_cost(&replay) < seed_cost(&base)
        && base.covered == replay.covered
        && visible_per_shape(&replay, shapes.len())
            .iter()
            .zip(visible_per_shape(&base, shapes.len()))
            .all(|(&(p, r), (old_p, old_r))| p <= old_p && r <= old_r)
    {
        eprintln!("joint color seed: reused fill routes after replay");
        base = replay;
    }
    let candidate = optimize(name, shapes, &trial, base, true);
    let internal = candidate.internal_trim_counts();
    let earlier = incumbent.internal_trim_counts();
    let within: usize = internal.iter().sum();
    let across = candidate.trim_count() - within;
    let previous_across = incumbent.trim_count() - earlier.iter().sum::<usize>();
    let accepted = (across + candidate.blocks.len(), candidate.blocks.len())
        < (
            previous_across + incumbent.blocks.len(),
            incumbent.blocks.len(),
        )
        && candidate.blocks.len() <= incumbent.blocks.len()
        && candidate.covered == incumbent.covered
        && candidate
            .per_shape
            .iter()
            .zip(&incumbent.per_shape)
            .all(|(&a, &b)| (a > 0) == (b > 0))
        && internal.iter().zip(&earlier).all(|(a, b)| a <= b)
        && visible_per_shape(&candidate, shapes.len())
            .iter()
            .zip(visible_per_shape(&incumbent, shapes.len()))
            .all(|(&(p, r), (old_p, old_r))| p <= old_p && r <= old_r)
        && {
            let earlier = crate::checks::machine_issues(&incumbent, options);
            crate::checks::machine_issues(&candidate, options)
                .iter()
                .all(|issue| earlier.contains(issue))
        };
    eprintln!(
        "joint color replay: {previous_across} -> {across} across fills, {within} internal; {}",
        if accepted {
            "accepted"
        } else {
            "kept incumbent"
        }
    );
    if accepted { candidate } else { incumbent }
}

fn optimize(
    name: &str,
    shapes: &[Shape],
    options: &PlanOptions,
    baseline: Design,
    joint_trial: bool,
) -> Design {
    if options.hat_order {
        return baseline;
    }
    let order = baseline.sew_order.clone();
    let mut entries = vec![None; shapes.len()];
    let mut exits = vec![None; shapes.len()];
    let mut proven = std::collections::HashSet::new();
    for (block, spans) in baseline.blocks.iter().zip(&baseline.stitch_shapes) {
        let mut last = None;
        for (run, owners) in block.runs.iter().zip(spans) {
            for (j, &(start, i)) in owners.iter().enumerate() {
                let end = owners.get(j + 1).map_or(run.pts.len(), |&(next, _)| next);
                let Some(points) = run.pts.get(start..end).filter(|p| !p.is_empty()) else {
                    continue;
                };
                entries[i].get_or_insert(points[0]);
                exits[i] = points.last().copied();
                if let Some(from) = last.filter(|&from| from != i)
                    && (j > 0 || !run.trim_before)
                {
                    proven.insert((from, i));
                }
                last = Some(i);
            }
        }
    }

    let movable = |i: usize| {
        let shape = &shapes[i];
        let p = &shape.params;
        matches!(
            p.kind.unwrap_or(Kind::Fill),
            Kind::Fill | Kind::Run | Kind::Satin
        ) && shape.joined.is_empty()
            && !p.hidden()
            && !p.locked()
            && p.start.is_none()
            && p.end.is_none()
            && p.via.is_none()
            && p.colors.as_ref().is_none_or(|c| c.len() < 2)
            && p.trim_before != Some(true)
            && (options.allow_reorder_ordered || p.order.is_none())
            && p.trim != Some(true)
            && p.stop != Some(true)
            && entries[i].is_some()
            && exits[i].is_some()
    };
    let bounds: Vec<_> = shapes
        .iter()
        .map(|s| super::geometry_bounds(&s.geometry))
        .collect();
    let mut proposals = Vec::new();
    let mut start = 0;
    while start < order.len() {
        let first = order[start];
        if !movable(first) {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < order.len()
            && movable(order[end])
            && shapes[order[end]].color == shapes[first].color
        {
            end += 1;
        }
        let block = &order[start..end];
        if (2..=MAX_REGIONS).contains(&block.len()) {
            let mut predecessors = vec![0; block.len()];
            for (j, &b) in block.iter().enumerate() {
                for (i, &a) in block[..j].iter().enumerate() {
                    if super::box_gap(&bounds[a], &bounds[b]) <= LAYERED
                        && object_gap(&shapes[a].geometry, &shapes[b].geometry) <= LAYERED
                    {
                        predecessors[j] |= 1 << i;
                    }
                }
            }
            let ground: Vec<_> = order[start..]
                .iter()
                .filter(|&&i| !shapes[i].params.hidden() && !baseline.covered[i])
                .filter_map(|&i| coverage(&shapes[i]))
                .collect();
            let parts: Vec<_> = ground
                .iter()
                .map(|(rings, rule)| (rings.as_slice(), *rule))
                .collect();
            let mut bounds = Bounds::empty();
            for p in ground.iter().flat_map(|(rings, _)| rings.iter().flatten()) {
                bounds.add(*p);
            }
            let zone = crate::route::Zone::new(&parts, bounds);
            let edges = block
                .iter()
                .map(|&a| {
                    block
                        .iter()
                        .map(|&b| {
                            let (from, to) = (exits[a].unwrap(), entries[b].unwrap());
                            let gap = from.dist(to);
                            let under = if a != b
                                && gap <= options.travel_route
                                && !proven.contains(&(a, b))
                            {
                                zone.as_ref().and_then(|z| {
                                    z.route_from(
                                        from,
                                        to,
                                        options.travel_route,
                                        options.max_jump_no_trim,
                                    )
                                })
                            } else {
                                None
                            };
                            let length = under.as_ref().map_or(gap, |path| {
                                from.dist(path[0]) + crate::geom::polyline_length(path)
                            });
                            Cost {
                                cuts: usize::from(
                                    !proven.contains(&(a, b))
                                        && gap > options.max_jump_no_trim
                                        && under.is_none(),
                                ),
                                length: length.round() as usize,
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            if let Some(tour) = tour(&predecessors, &edges) {
                let candidate: Vec<_> = tour.iter().map(|&i| block[i]).collect();
                if candidate != block {
                    proposals.push((start, candidate));
                }
            }
        }
        start = end;
    }
    let base_visible = visible_per_shape(&baseline, shapes.len());
    let mut samples = vec![Vec::new(); shapes.len()];
    remember_modes(&baseline, &base_visible, &mut samples);
    let mut best = baseline;
    let mut chosen = order;
    let compatible = |candidate: &Design, current: &Design| {
        candidate
            .blocks
            .iter()
            .map(|b| b.color)
            .eq(current.blocks.iter().map(|b| b.color))
            && candidate.covered == current.covered
            && candidate
                .per_shape
                .iter()
                .zip(&current.per_shape)
                .all(|(&a, &b)| a > 0 || b == 0)
            && visible_per_shape(candidate, shapes.len())
                .iter()
                .zip(&base_visible)
                .all(|(&(paths, rows), &(base_paths, base_rows))| {
                    paths <= base_paths && rows <= base_rows
                })
    };
    let acceptable = |candidate: &Design, current: &Design| {
        candidate.trim_count() < current.trim_count()
            && compatible(candidate, current)
            && (!joint_trial
                || candidate
                    .internal_trim_counts()
                    .iter()
                    .zip(current.internal_trim_counts())
                    .all(|(&a, b)| a <= b))
    };
    let mut opt = options.clone();
    opt.retrace_limit = 0.0;
    let mut cache = PlanCache::default();
    let mut all = chosen.clone();
    for (start, block) in &proposals {
        all[*start..*start + block.len()].copy_from_slice(block);
    }
    if all != chosen {
        opt.region_order = Some(all);
        let candidate = plan_cached(name, shapes, &opt, &mut cache);
        remember_modes(&candidate, &base_visible, &mut samples);
        if acceptable(&candidate, &best) {
            best = candidate;
        } else {
            for (start, block) in proposals.into_iter().take(6) {
                let mut trial = chosen.clone();
                trial[start..start + block.len()].copy_from_slice(&block);
                opt.region_order = Some(trial.clone());
                let candidate = plan_cached(name, shapes, &opt, &mut cache);
                remember_modes(&candidate, &base_visible, &mut samples);
                if acceptable(&candidate, &best) {
                    chosen = trial;
                    best = candidate;
                }
            }
        }
    }
    opt.region_order = Some(best.sew_order.clone());
    let mut best_options = opt.clone();
    // Use the remaining trimmed transitions to select departure and arrival
    // regions. Try departure changes alone as well as with new underlay
    // entries: a different underlay may make a later connection worse.
    let mut departures = Vec::new();
    let mut arrivals = Vec::new();
    for (block, spans) in best.blocks.iter().zip(&best.stitch_shapes) {
        for (run, pair) in block.runs.iter().skip(1).zip(spans.windows(2)) {
            if run.trim_before
                && let (Some(&(_, a)), Some(&(_, b))) = (pair[0].last(), pair[1].first())
                && a != b
                && movable(a)
                && movable(b)
            {
                departures.push(a);
                arrivals.push(b);
            }
        }
    }
    for entries in [false, true] {
        if departures.is_empty() {
            break;
        }
        opt.region_entries = entries;
        opt.region_endpoints.clone_from(&departures);
        if entries {
            opt.region_endpoints.extend(&arrivals);
        }
        opt.region_endpoints.sort_unstable();
        opt.region_endpoints.dedup();
        let candidate = plan_cached(name, shapes, &opt, &mut cache);
        remember_modes(&candidate, &base_visible, &mut samples);
        if acceptable(&candidate, &best) {
            best = candidate;
            best_options = opt.clone();
            continue;
        }
        // A departure can save a trim in one thread block while altering
        // useful coverage in another. Keep the promising blocks and replay
        // their combination, including the travel visibility check.
        let trims = |block: &super::Block| block.runs.iter().filter(|r| r.trim_before).count();
        let count = opt.region_endpoints.len();
        if candidate.blocks.len() == best.blocks.len() {
            let visible = visible_per_shape(&candidate, shapes.len());
            opt.region_endpoints.retain(|i| {
                best.block_shapes
                    .iter()
                    .position(|b| b.contains(i))
                    .is_some_and(|k| {
                        candidate.blocks[k].color == best.blocks[k].color
                            && trims(&candidate.blocks[k]) < trims(&best.blocks[k])
                            && best.block_shapes[k].iter().all(|&j| {
                                visible[j].0 <= base_visible[j].0
                                    && visible[j].1 <= base_visible[j].1
                            })
                    })
            });
            if !opt.region_endpoints.is_empty() && opt.region_endpoints.len() < count {
                let candidate = plan_cached(name, shapes, &opt, &mut cache);
                remember_modes(&candidate, &base_visible, &mut samples);
                if acceptable(&candidate, &best) {
                    best = candidate;
                    best_options = opt.clone();
                }
            }
        }
    }
    for repair in 0..(3 + usize::from(options.postman_python.is_some())) {
        let internal = best.internal_trim_counts();
        let before_internal: usize = internal.iter().sum();
        let before_external = best.trim_count() - before_internal;
        let before_visible = visible_per_shape(&best, shapes.len());
        let mut targets: Vec<_> = internal
            .iter()
            .enumerate()
            .filter_map(|(i, &count)| (count != 0 && movable(i)).then_some(i))
            .collect();
        if targets.is_empty() {
            break;
        }
        for _ in 0..2 {
            let mut trial = best_options.clone();
            match repair {
                0 => trial.repair_fill_breaks.clone_from(&targets),
                1 => trial.repair_fill_joins.clone_from(&targets),
                2 => trial.repair_fill_turns.clone_from(&targets),
                _ => trial.postman_fills.clone_from(&targets),
            }
            if repair < 3 {
                trial.repair_fill_breaks.extend(targets.iter().copied());
                trial.repair_fill_breaks.sort_unstable();
                trial.repair_fill_breaks.dedup();
            }
            let candidate = plan_cached(name, shapes, &trial, &mut cache);
            remember_modes(&candidate, &base_visible, &mut samples);
            let counts = candidate.internal_trim_counts();
            let after_internal: usize = counts.iter().sum();
            let visible = visible_per_shape(&candidate, shapes.len());
            let safe = |i: usize| {
                counts[i] <= internal[i]
                    && visible[i].0 <= before_visible[i].0
                    && visible[i].1 <= before_visible[i].1
            };
            if after_internal < before_internal
                && candidate.trim_count() - after_internal <= before_external
                && (0..shapes.len()).all(safe)
                && acceptable(&candidate, &best)
            {
                best = candidate;
                best_options = trial;
                break;
            }
            let count = targets.len();
            targets.retain(|&i| safe(i) && counts[i] < internal[i]);
            if targets.is_empty() || targets.len() == count {
                break;
            }
        }
    }
    if options.record_fill_routes {
        let proposals = mode_proposals(&best, shapes, options, &samples, movable);
        let sizes: Vec<_> = proposals.iter().map(|(_, block)| block.len()).collect();
        eprintln!(
            "global route: {} regions with alternate routes; proposed stretches {sizes:?}",
            samples.iter().filter(|modes| modes.len() > 1).count()
        );
        if !proposals.is_empty() {
            let mut opt = best_options.clone();
            opt.region_order = Some(best.sew_order.clone());
            opt.fixed_fill_routes.clone_from(&best.fill_routes);
            // A variant is reused only for its exact effective geometry.
            // All connectors, including those inside a fixed route, must
            // be generated again in the new order.
            let run = |opt: &PlanOptions, current: &Design, cache: &mut PlanCache| {
                let candidate = plan_cached(name, shapes, opt, cache);
                let internal: usize = candidate.internal_trim_counts().iter().sum();
                let prev_internal: usize = current.internal_trim_counts().iter().sum();
                (acceptable(&candidate, current)
                    && internal <= prev_internal
                    && candidate.trim_count() - internal < current.trim_count() - prev_internal)
                    .then_some(candidate)
            };
            let mut all = opt.clone();
            for (from, block) in &proposals {
                apply_modes(&mut all, *from, block);
            }
            if let Some(candidate) = run(&all, &best, &mut cache) {
                best = candidate;
            } else {
                for (from, block) in proposals {
                    let mut trial = opt.clone();
                    apply_modes(&mut trial, from, &block);
                    if let Some(candidate) = run(&trial, &best, &mut cache) {
                        best = candidate;
                        opt = trial;
                    }
                }
            }
        }
    }
    if options.retrace_limit > 0.0 {
        let mut trial = best_options;
        trial.region_order = Some(best.sew_order.clone());
        trial.fixed_fill_routes.clone_from(&best.fill_routes);
        trial.record_fill_routes = true;
        trial.retrace_limit = options.retrace_limit;
        trial.travel_route = trial.travel_route.max(trial.retrace_limit);
        let improves = |candidate: &Design, best: &Design| {
            let internal = candidate.internal_trim_counts();
            let earlier = best.internal_trim_counts();
            acceptable(candidate, best)
                && internal.iter().zip(&earlier).all(|(a, b)| a <= b)
                && candidate.trim_count() - internal.iter().sum::<usize>()
                    < best.trim_count() - earlier.iter().sum::<usize>()
        };
        let mut accepted_trial = trial.clone();
        for (network, entries) in [(false, false), (true, false), (true, true)] {
            let mut probe = accepted_trial.clone();
            if entries {
                probe.fixed_fill_routes.clone_from(&best.fill_routes);
                for (block, spans) in best.blocks.iter().zip(&best.stitch_shapes) {
                    for (run, pair) in block.runs.iter().skip(1).zip(spans.windows(2)) {
                        if run.trim_before
                            && let (Some(&(_, a)), Some(&(_, b))) =
                                (pair[0].last(), pair[1].first())
                            && a != b
                            && movable(b)
                        {
                            probe.retrace_entries.push(b);
                        }
                    }
                }
                probe.retrace_entries.sort_unstable();
                probe.retrace_entries.dedup();
                if probe.retrace_entries.is_empty() {
                    break;
                }
            }
            probe.retrace_network = network;
            let candidate = plan_cached(name, shapes, &probe, &mut cache);
            if improves(&candidate, &best) {
                accepted_trial = probe;
                best = candidate;
            }
        }
        trial = accepted_trial;
        let pairs = paired_ports(&best, shapes, &trial, movable);
        eprintln!("paired ports: {} candidate connections", pairs.len());
        let mut cuts = cross_cuts(&best);
        let mut fixed = vec![false; shapes.len()];
        trial.retrace_entries.clear();
        trial.retrace_network = best.network_retraces > 0;
        for [(a, source), (b, target)] in pairs {
            if fixed[a] || fixed[b] || !cuts.contains(&(a, b)) {
                continue;
            }
            trial.fixed_fill_routes.clone_from(&best.fill_routes);
            trial.fixed_fill_routes[a] = Some(source);
            trial.fixed_fill_routes[b] = Some(target);
            let candidate = plan_cached(name, shapes, &trial, &mut cache);
            let actual = cross_cuts(&candidate);
            let clean = preserves_joins(&cuts, &actual, (a, b));
            let accepted = clean && improves(&candidate, &best);
            let added = actual
                .difference(&cuts)
                .map(|&(from, to)| format!("{} -> {}", shapes[from].id, shapes[to].id))
                .collect::<Vec<_>>();
            eprintln!(
                "paired replay {} -> {}: {} -> {} trims; target {}; new seams {added:?}; {}",
                shapes[a].id,
                shapes[b].id,
                best.trim_count(),
                candidate.trim_count(),
                if actual.contains(&(a, b)) {
                    "still cut"
                } else {
                    "joined"
                },
                if accepted {
                    "accepted"
                } else {
                    "kept incumbent"
                }
            );
            if accepted {
                cuts = actual;
                fixed[a] = true;
                fixed[b] = true;
                best = candidate;
            }
        }
        // Wilcom Closest Join pass: for remaining cross-region cuts (a -> b)
        // where fill `a` can reach `b` from an interior waist point closer than
        // its natural row ends, split `a` into two halves meeting right at the
        // closest boundary point to `b`.
        let remaining_cuts: Vec<(usize, usize)> = cuts
            .iter()
            .copied()
            .filter(|&(a, b)| {
                movable(a)
                    && movable(b)
                    && shapes[a].params.kind.unwrap_or(Kind::Fill) == Kind::Fill
                    && shapes[a].params.end.is_none()
            })
            .collect();
        // Screen by true boundary gap first: waist-splitting only eliminates cuts across
        // short/medium gaps (<= 12 mm), and capping to the 14 tightest pairs avoids O(N^2)
        // full re-plans on 25–45 mm cross-canvas jumps.
        let max_cj_gap = options.retrace_limit.max(40.0).min(120.0);
        let mut cj_pairs: Vec<(usize, usize, P, P, f64)> = remaining_cuts
            .into_iter()
            .filter_map(|(a, b)| {
                let (p_a, p_b, gap) =
                    closest_boundary_pair(&shapes[a].geometry, &shapes[b].geometry)?;
                (gap <= max_cj_gap).then_some((a, b, p_a, p_b, gap))
            })
            .collect();
        cj_pairs.sort_by(|x, y| x.4.total_cmp(&y.4));
        cj_pairs.truncate(14);
        for (a, b, p_a, p_b, gap) in cj_pairs {
            let need_exit_a = !best
                .fill_routes
                .get(a)
                .and_then(|r| r.as_ref())
                .and_then(|r| r.exit)
                .is_some_and(|ex| ex.dist(p_a) <= 3.0);
            let need_entry_b = matches!(
                shapes[b].params.kind.unwrap_or(Kind::Fill),
                Kind::Fill
            ) && !best
                .fill_routes
                .get(b)
                .and_then(|r| r.as_ref())
                .and_then(|r| r.entry)
                .is_some_and(|en| en.dist(p_b) <= 3.0);
            if !need_exit_a && !need_entry_b {
                continue;
            }
            let mut cj = trial.clone();
            cj.fixed_fill_routes.clone_from(&best.fill_routes);
            if let Some(slot) = cj.fixed_fill_routes.get_mut(a) {
                *slot = None;
            }
            if let Some(slot) = cj.fixed_fill_routes.get_mut(b) {
                *slot = None;
            }
            if need_exit_a {
                cj.closest_join_exits.push((a, p_a));
            }
            if need_entry_b {
                cj.closest_join_entries.push((b, p_b));
            }
            cj.region_entries = true;
            for idx in [a, b] {
                if !cj.region_endpoints.contains(&idx) {
                    cj.region_endpoints.push(idx);
                }
            }
            let candidate = plan_cached(name, shapes, &cj, &mut cache);
            let actual = cross_cuts(&candidate);
            let previous_visibility = visible_per_shape(&best, shapes.len());
            let accepted = !actual.contains(&(a, b))
                && preserves_joins(&cuts, &actual, (a, b))
                && acceptable(&candidate, &best)
                && visible_per_shape(&candidate, shapes.len())
                    .iter()
                    .zip(&previous_visibility)
                    .all(|(&(p, r), &(old_p, old_r))| p <= old_p && r <= old_r)
                && {
                    let earlier = crate::checks::machine_issues(&best, options);
                    crate::checks::machine_issues(&candidate, options)
                        .iter()
                        .all(|issue| earlier.contains(issue))
                };
            eprintln!(
                "closest join {} -> {} (gap {:.1} mm): {} -> {} trims; {}",
                shapes[a].id,
                shapes[b].id,
                gap / 10.0,
                best.trim_count(),
                candidate.trim_count(),
                if accepted {
                    "accepted"
                } else {
                    "kept incumbent"
                }
            );
            if accepted {
                cuts = actual;
                if need_exit_a {
                    trial.closest_join_exits.push((a, p_a));
                }
                if need_entry_b {
                    trial.closest_join_entries.push((b, p_b));
                }
                trial.region_entries = true;
                for idx in [a, b] {
                    if !trial.region_endpoints.contains(&idx) {
                        trial.region_endpoints.push(idx);
                    }
                }
                best = candidate;
            }
        }
        // Tier-2 Satin Auto-Branching pass (runs BEFORE Tier-3/4 retraces):
        // symmetric with Fill Closest Join — splits an open satin column at
        // ANY junction point `p_a` / `p_b` (start B for L/Y branches, OR
        // interior midpoint M for `T` / `工` / `H` junctions), burying a single
        // center-run beneath a pure single-layer satin cover (~70% less extra
        // thread than Tier-4 sparse-zigzag return, zero surface return stitches).
        let satin_cuts: Vec<(usize, usize)> = cuts
            .iter()
            .copied()
            .filter(|&(a, b)| {
                movable(a)
                    && movable(b)
                    && ((shapes[a].params.kind == Some(Kind::Satin)
                        && shapes[a].params.end.is_none())
                        || (shapes[b].params.kind == Some(Kind::Satin)
                            && shapes[b].params.start.is_none()))
            })
            .collect();
        for (a, b) in satin_cuts {
            let Some((p_a, p_b, gap)) =
                closest_boundary_pair(&shapes[a].geometry, &shapes[b].geometry)
            else {
                continue;
            };
            if gap > options.retrace_limit.max(options.travel_route) {
                continue;
            }
            let mut ab = trial.clone();
            ab.fixed_fill_routes.clone_from(&best.fill_routes);
            if let Some(slot) = ab.fixed_fill_routes.get_mut(a) {
                *slot = None;
            }
            if let Some(slot) = ab.fixed_fill_routes.get_mut(b) {
                *slot = None;
            }
            let set_a = shapes[a].params.kind == Some(Kind::Satin) && shapes[a].params.end.is_none();
            let set_b =
                shapes[b].params.kind == Some(Kind::Satin) && shapes[b].params.start.is_none();
            if set_a {
                ab.satin_exit_targets.push((a, p_a));
            }
            if set_b {
                ab.satin_entry_targets.push((b, p_b));
            }
            ab.region_entries = true;
            for idx in [a, b] {
                if !ab.region_endpoints.contains(&idx) {
                    ab.region_endpoints.push(idx);
                }
            }
            let candidate = plan_cached(name, shapes, &ab, &mut cache);
            let actual = cross_cuts(&candidate);
            let previous_visibility = visible_per_shape(&best, shapes.len());
            let accepted = !actual.contains(&(a, b))
                && preserves_joins(&cuts, &actual, (a, b))
                && acceptable(&candidate, &best)
                && visible_per_shape(&candidate, shapes.len())
                    .iter()
                    .zip(&previous_visibility)
                    .all(|(&(p, r), &(old_p, old_r))| p <= old_p && r <= old_r)
                && {
                    let earlier = crate::checks::machine_issues(&best, options);
                    crate::checks::machine_issues(&candidate, options)
                        .iter()
                        .all(|issue| earlier.contains(issue))
                };
            eprintln!(
                "satin auto-branch {} -> {} (gap {:.1} mm): {} -> {} trims; {}",
                shapes[a].id,
                shapes[b].id,
                gap / 10.0,
                best.trim_count(),
                candidate.trim_count(),
                if accepted {
                    "accepted"
                } else {
                    "kept incumbent"
                }
            );
            if accepted {
                cuts = actual;
                if set_a {
                    trial.satin_exit_targets.push((a, p_a));
                }
                if set_b {
                    trial.satin_entry_targets.push((b, p_b));
                }
                trial.region_entries = true;
                for idx in [a, b] {
                    if !trial.region_endpoints.contains(&idx) {
                        trial.region_endpoints.push(idx);
                    }
                }
                best = candidate;
            }
        }
        let targets: Vec<_> = best
            .internal_trim_counts()
            .iter()
            .enumerate()
            .filter_map(|(i, &cuts)| (cuts > 0 && movable(i)).then_some(i))
            .collect();
        if !targets.is_empty() {
            trial.fixed_fill_routes.clone_from(&best.fill_routes);
            let try_internal = |trial: &PlanOptions,
                                best: &Design,
                                cache: &mut PlanCache,
                                name_of_pass: &str,
                                active: &[usize]| {
                let candidate = plan_cached(name, shapes, trial, cache);
                let (previous, current) = (
                    best.internal_trim_counts(),
                    candidate.internal_trim_counts(),
                );
                let previous_total: usize = previous.iter().sum();
                let current_total: usize = current.iter().sum();
                let accepted = current_total < previous_total
                    && current.iter().zip(&previous).all(|(a, b)| a <= b)
                    && (joint_trial
                        || candidate.trim_count() - current_total
                            <= best.trim_count() - previous_total
                            && cross_cuts(&candidate).is_subset(&cross_cuts(best)))
                    && visible_per_shape(&candidate, shapes.len())
                        .iter()
                        .zip(visible_per_shape(best, shapes.len()))
                        .all(|(&(paths, rows), (old_paths, old_rows))| {
                            paths <= old_paths && rows <= old_rows
                        })
                    && if joint_trial {
                        compatible(&candidate, best)
                    } else {
                        acceptable(&candidate, best)
                    };
                let changes = active
                    .iter()
                    .map(|&i| format!("{} {}→{}", shapes[i].id, previous[i], current[i]))
                    .collect::<Vec<_>>();
                eprintln!(
                    "{name_of_pass}: {previous_total} -> {current_total} trims {changes:?}; {}",
                    if accepted {
                        "accepted"
                    } else {
                        "kept incumbent"
                    }
                );
                accepted.then_some(candidate)
            };
            trial.retrace_internal = targets.clone();
            if let Some(candidate) = try_internal(
                &trial,
                &best,
                &mut cache,
                "internal retrace",
                &trial.retrace_internal,
            ) {
                best = candidate;
            } else if targets.len() > 1 {
                let mut accepted = Vec::new();
                for i in targets {
                    trial.fixed_fill_routes.clone_from(&best.fill_routes);
                    trial.retrace_internal.clone_from(&accepted);
                    trial.retrace_internal.push(i);
                    if let Some(candidate) = try_internal(
                        &trial,
                        &best,
                        &mut cache,
                        "internal retrace",
                        &trial.retrace_internal,
                    ) {
                        accepted.push(i);
                        best = candidate;
                    }
                }
                trial.retrace_internal = accepted;
            }
            let mut accepted_retrace = trial.retrace_internal.clone();
            let leftovers: Vec<_> = best
                .internal_trim_counts()
                .iter()
                .enumerate()
                .filter_map(|(i, &cuts)| (cuts > 0 && movable(i)).then_some(i))
                .collect();
            if !leftovers.is_empty() {
                trial.retrace_internal = accepted_retrace.clone();
                trial.retrace_internal.extend(leftovers.iter().copied());
                trial.retrace_internal.sort_unstable();
                trial.retrace_internal.dedup();
                trial.fixed_fill_routes.clone_from(&best.fill_routes);
                trial.fill_from_far_end.clone_from(&leftovers);
                if let Some(candidate) = try_internal(
                    &trial,
                    &best,
                    &mut cache,
                    "fill from far end",
                    &trial.fill_from_far_end,
                ) {
                    accepted_retrace.clone_from(&trial.retrace_internal);
                    best = candidate;
                } else if leftovers.len() > 1 {
                    let mut accepted_far = Vec::new();
                    for i in leftovers {
                        trial.fixed_fill_routes.clone_from(&best.fill_routes);
                        trial.retrace_internal.clone_from(&accepted_retrace);
                        if !trial.retrace_internal.contains(&i) {
                            trial.retrace_internal.push(i);
                        }
                        trial.fill_from_far_end.clone_from(&accepted_far);
                        trial.fill_from_far_end.push(i);
                        if let Some(candidate) = try_internal(
                            &trial,
                            &best,
                            &mut cache,
                            "fill from far end",
                            &[i],
                        ) {
                            accepted_far.push(i);
                            if !accepted_retrace.contains(&i) {
                                accepted_retrace.push(i);
                            }
                            best = candidate;
                        }
                    }
                    trial.retrace_internal.clone_from(&accepted_retrace);
                    trial.fill_from_far_end = accepted_far;
                } else {
                    trial.retrace_internal.clone_from(&accepted_retrace);
                    trial.fill_from_far_end.clear();
                }
            }
            if trial.postman_python.is_some() {
                trial.fill_from_far_end.clear();
                trial.retrace_internal.clone_from(&accepted_retrace);
                trial.defer_blocking_rows = best
                    .internal_trim_counts()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &cuts)| {
                        (cuts >= 2
                            && movable(i)
                            && shapes[i].params.kind.unwrap_or(Kind::Fill) == Kind::Fill)
                            .then_some(i)
                    })
                    .collect();
                if !trial.defer_blocking_rows.is_empty() {
                    trial.fixed_fill_routes.clone_from(&best.fill_routes);
                    if let Some(candidate) = try_internal(
                        &trial,
                        &best,
                        &mut cache,
                        "defer blocking rows",
                        &trial.defer_blocking_rows,
                    ) {
                        best = candidate;
                    }
                }
            }
            trial.fill_from_far_end.clear();
            trial.defer_blocking_rows.clear();
            trial.retrace_internal.clone_from(&accepted_retrace);
            let detour_targets: Vec<_> = best
                .internal_trim_counts()
                .iter()
                .enumerate()
                .filter_map(|(i, &cuts)| (cuts > 0 && movable(i)).then_some(i))
                .collect();
            for i in detour_targets {
                trial.search_fill_detours.push(i);
                trial.fixed_fill_routes.clone_from(&best.fill_routes);
                if let Some(candidate) =
                    try_internal(&trial, &best, &mut cache, "alternate fill detours", &[i])
                {
                    best = candidate;
                } else {
                    trial.search_fill_detours.pop();
                }
            }
            // Tier-3b Inset Edge-Walk inside concave fills: ONLY for stubborn
            // fills that still have internal trims after ALL Tier 1–3a passes.
            let edge_walk_targets: Vec<_> = best
                .internal_trim_counts()
                .iter()
                .enumerate()
                .filter_map(|(i, &cuts)| {
                    (cuts > 0
                        && movable(i)
                        && shapes[i].params.kind.unwrap_or(Kind::Fill) == Kind::Fill)
                        .then_some(i)
                })
                .collect();
            for i in edge_walk_targets {
                trial.fill_edge_walk_internal.push(i);
                trial.fixed_fill_routes.clone_from(&best.fill_routes);
                if let Some(candidate) =
                    try_internal(&trial, &best, &mut cache, "fill inset edge-walk", &[i])
                {
                    best = candidate;
                } else {
                    trial.fill_edge_walk_internal.pop();
                }
            }
        }
    }
    if options.retrace_limit > 0.0 {
        return repair_cross_region_cuts(best, shapes, options, movable, acceptable);
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_colors_can_group_across_disjoint_shapes_but_not_an_explicit_trim() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="10mm" viewBox="0 0 30 10">
            <path fill="#0d3a0d" d="M0 0H8V10H0Z"/>
            <path fill="#b5d991" d="M10 0H18V10H10Z"/>
            <path fill="#0d3a0d" d="M20 0H28V10H20Z"/>
        </svg>"##;
        let mut doc = crate::document::Document::from_svg(svg, "group", None).unwrap();
        let options = doc.plan_options();
        assert_eq!(
            color_schedule(&doc.shapes, &[0, 1, 2], &options),
            Some(vec![0, 2, 1])
        );
        doc.shapes[1].params.trim_before = Some(true);
        assert_eq!(color_schedule(&doc.shapes, &[0, 1, 2], &options), None);
    }

    #[test]
    fn a_seven_color_beam_keeps_the_bridge_available() {
        let mut svg = String::from(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="140mm" height="15mm" viewBox="0 0 140 15">
            <path fill="#0d3a0d" d="M10 0H20V15H10Z"/>
            <path fill="#b5d991" d="M0 0H10V15H0Z"/>
            <path fill="#b5d991" d="M20 0H30V15H20Z"/>"##,
        );
        for i in 0..5 {
            use std::fmt::Write;
            write!(
                svg,
                r##"<path fill="#{:02x}2266" d="M{} 0h8v15h-8Z"/>"##,
                i * 30,
                40 + i * 18
            )
            .unwrap();
        }
        svg.push_str("</svg>");
        let doc = crate::document::Document::from_svg(&svg, "beam", None).unwrap();
        let order: Vec<_> = (0..doc.shapes.len()).collect();
        let scheduled = color_schedule(&doc.shapes, &order, &doc.plan_options()).unwrap();
        let at = |shape| scheduled.iter().position(|&i| i == shape).unwrap();
        assert!(at(1) < at(0) && at(2) < at(0));
    }

    #[test]
    fn color_schedule_uses_later_cover_and_preserves_overlapping_layers() {
        let artwork = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="15mm" viewBox="0 0 30 15">
            <path fill="#0d3a0d" d="M10 0H20V15H10Z"/>
            <path fill="#b5d991" d="M0 0H10V15H0Z"/>
            <path fill="#b5d991" d="M20 0H30V15H20Z"/>
        </svg>"##;
        let document = crate::document::Document::from_svg(artwork, "cover", None).unwrap();
        let order = [0, 1, 2];
        assert_eq!(
            color_schedule(&document.shapes, &order, &document.plan_options()),
            Some(vec![1, 2, 0])
        );
        let mut options = document.plan_options();
        options.retrace_limit = 1000.0;
        options.record_fill_routes = true;
        let baseline = super::super::plan(&document.name, &document.shapes, &options);
        assert_eq!(baseline.trim_count(), 1);
        let candidate = optimize_joint(&document.name, &document.shapes, &options, baseline);
        assert_eq!(candidate.trim_count(), 0);
        assert_eq!(candidate.blocks.len(), 2);
        assert_eq!(candidate.sew_order, [1, 2, 0]);
        let overlapped = artwork.replace("M10 0H20V15H10Z", "M9 0H21V15H9Z");
        let document = crate::document::Document::from_svg(&overlapped, "overlap", None).unwrap();
        assert_eq!(
            color_schedule(&document.shapes, &order, &document.plan_options()),
            None
        );
    }

    #[test]
    fn a_cross_region_connection_transfers_the_incoming_needle_ownership_and_travel() {
        let p = |x| P::new(x, 0.0);
        let mut design = Design {
            blocks: vec![super::super::Block {
                color: [0, 0, 0],
                runs: vec![
                    super::super::Run {
                        pts: vec![p(0.0), p(10.0)],
                        trim_before: false,
                    },
                    super::super::Run {
                        pts: vec![p(40.0), p(50.0), p(60.0)],
                        trim_before: true,
                    },
                ],
            }],
            stitch_shapes: vec![vec![vec![(0, 0)], vec![(0, 1), (2, 2)]]],
            travels: vec![super::super::Travel {
                how: TravelHow::Under,
                shape: 2,
                block: 0,
                run: 1,
                from: 1,
                to: 2,
            }],
            ..Design::default()
        };
        join_runs(&mut design, 0, 1, 1, vec![p(25.0), p(40.0)], TravelHow::Under);
        assert_eq!(design.trim_count(), 0);
        assert_eq!(
            design.blocks[0].runs[0].pts,
            [0.0, 10.0, 25.0, 40.0, 50.0, 60.0].map(p)
        );
        assert_eq!(design.stitch_shapes[0][0], [(0, 0), (2, 1), (5, 2)]);
        assert_eq!(
            (
                design.travels[0].run,
                design.travels[0].from,
                design.travels[0].to
            ),
            (0, 4, 5)
        );
        assert_eq!(
            (
                design.travels[1].run,
                design.travels[1].from,
                design.travels[1].to
            ),
            (0, 1, 3)
        );
    }

    #[test]
    fn feedback_rejects_moving_a_cut_even_if_the_count_goes_down() {
        let old = [(0, 1), (3, 4)].into_iter().collect();
        let moved = [(1, 2)].into_iter().collect();
        let clean = [(3, 4)].into_iter().collect();
        assert!(!preserves_joins(&old, &moved, (0, 1)));
        assert!(preserves_joins(&old, &clean, (0, 1)));
        assert!(!preserves_joins(&old, &clean, (3, 4)));
    }

    #[test]
    fn a_cut_can_need_both_ports_to_change() {
        let doc = crate::document::Document::from_svg(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="10mm" viewBox="0 0 30 10">
                <rect x="0" y="1" width="10" height="3" fill="#33662b"/>
                <rect x="12" y="1" width="10" height="3" fill="#33662b"/>
            </svg>"##,
            "two regions",
            None,
        )
        .unwrap();
        let mut shapes = doc.shapes.clone();
        for (shape, (a, b)) in shapes.iter_mut().zip([(-100.0, 0.0), (5.0, 110.0)]) {
            shape.geometry = crate::svg::Geometry::Fill {
                rule: crate::geom::FillRule::NonZero,
                rings: vec![vec![
                    P::new(a, -15.0),
                    P::new(b, -15.0),
                    P::new(b, 15.0),
                    P::new(a, 15.0),
                ]],
            };
        }
        let route = |i: usize, a: f64, b: f64| {
            let (a, b) = (P::new(a, 0.0), P::new(b, 0.0));
            Arc::new(FillRoute {
                geometry: super::super::geometry_key(&shapes[i].geometry),
                groups: vec![(0, vec![vec![a, b]])],
                entry: Some(a),
                exit: Some(b),
            })
        };
        let best = Design {
            sew_order: vec![0, 1],
            covered: vec![false, false],
            fill_routes: vec![Some(route(0, 0.0, -100.0)), Some(route(1, 110.0, 5.0))],
            blocks: vec![super::super::Block {
                color: [51, 102, 43],
                runs: vec![
                    super::super::Run {
                        pts: Vec::new(),
                        trim_before: false,
                    },
                    super::super::Run {
                        pts: Vec::new(),
                        trim_before: true,
                    },
                ],
            }],
            stitch_shapes: vec![vec![vec![(0, 0)], vec![(0, 1)]]],
            ..Default::default()
        };
        let mut options = PlanOptions {
            remove_overlaps: false,
            record_fill_routes: true,
            short_travel: false,
            travel_route: 30.0,
            travel_inside: 30.0,
            retrace_limit: 30.0,
            ..Default::default()
        };
        let pairs = paired_ports(&best, &shapes, &options, |_| true);
        assert_eq!(pairs.len(), 1);
        let [(a, source), (b, target)] = &pairs[0];
        assert_eq!((*a, *b), (0, 1));
        assert_eq!(source.exit, Some(P::new(0.0, 0.0)));
        assert_eq!(target.entry, Some(P::new(5.0, 0.0)));
        let mut cache = PlanCache::default();
        for (a, b, expected) in [
            (false, false, 1),
            (true, false, 1),
            (false, true, 1),
            (true, true, 0),
        ] {
            options.fixed_fill_routes = vec![
                if a {
                    Some(source.clone())
                } else {
                    best.fill_routes[0].clone()
                },
                if b {
                    Some(target.clone())
                } else {
                    best.fill_routes[1].clone()
                },
            ];
            let replay = plan_cached("two regions", &shapes, &options, &mut cache);
            assert_eq!(replay.trim_count(), expected);
        }
    }

    #[test]
    fn joint_search_selects_a_port_pair_and_respects_remaining_cover() {
        let mode = |cuts| Mode {
            cuts,
            route: Arc::new(FillRoute {
                geometry: 0,
                groups: Vec::new(),
                entry: None,
                exit: None,
            }),
        };
        let a = mode(0);
        let b = mode(0);
        let c = mode(0);
        let other_b = mode(0);
        let modes = [(0, &a), (1, &b), (1, &other_b), (2, &c)];
        let mut edges: Vec<Vec<_>> = (0..4)
            .map(|_| {
                (0..4)
                    .map(|_| Connection {
                        gap: 10,
                        route: None,
                    })
                    .collect()
            })
            .collect();
        edges[0][2].route = Some((10, vec![1 << 2]));
        edges[2][3].route = Some((10, vec![]));
        edges[0][3].route = Some((1, vec![]));
        edges[3][2].route = Some((1, vec![1 << 2]));
        assert_eq!(mode_tour(&[0, 1, 1], &modes, &edges), Some(vec![0, 2, 3]));
    }

    #[test]
    fn tour_prefers_uncut_paths_while_respecting_layers() {
        let cut = Cost { cuts: 1, length: 1 };
        let sewn = Cost {
            cuts: 0,
            length: 100,
        };
        let edges = vec![
            vec![cut, cut, sewn],
            vec![sewn, cut, cut],
            vec![cut, sewn, cut],
        ];
        // Region 2 is sewn over region 0. The shortest uncut order that
        // respects that layer is 0 → 2 → 1, even if one edge is long.
        assert_eq!(tour(&[0, 0, 1], &edges), Some(vec![0, 2, 1]));
        // If region 1 must be sewn between 0 and 2, that route is blocked.
        assert_eq!(tour(&[0, 1, 3], &edges), Some(vec![0, 1, 2]));
    }

    #[test]
    fn closest_join_waist_exit_eliminates_side_cut() {
        // Tall fill `a` (x=0..8, y=0..24) with horizontal rows (a=0) and
        // fill `b` (x=8.4..16, y=10..14) touching only along `a`'s middle waist.
        // Without waist-splitting, `a` exits at y=0 or y=24 (~10 mm from `b`),
        // forcing a trim. Closest Join splits `a` at y=12 and joins cleanly.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="26mm" viewBox="0 0 20 26">
            <path id="a_fill_a=0_u=0" fill="#2d6a30" d="M1 1 H9 V25 H1 Z"/>
            <path id="b_fill_a=0_u=0" fill="#2d6a30" d="M9.4 11 H17 V15 H9.4 Z"/>
        </svg>"##;
        let shapes = crate::document::Document::from_svg(svg, "waist", None)
            .unwrap()
            .shapes;
        let mut opt = PlanOptions {
            record_fill_routes: true,
            ..PlanOptions::default()
        };
        let baseline = super::super::plan("waist", &shapes, &opt);
        assert!(
            baseline.trim_count() >= 1,
            "baseline without waist Closest Join should trim between a and b"
        );
        opt.retrace_limit = 500.0;
        let optimized = optimize_joint("waist", &shapes, &opt, baseline);
        assert_eq!(
            optimized.trim_count(),
            0,
            "Closest Join waist-split should eliminate the trim between a and b"
        );
    }

    #[test]
    fn satin_auto_branching_takes_priority_over_sparse_return_for_b_to_a_to_c() {
        // B=(10,15) -> A=(10,2) satin sewn first, then C=(10.2,15) -> (24,15).
        // Tier-2 Auto-Branching should win FIRST: buried single center-run B->A
        // + reversed satin A->B ending right at B into C (zero surface return
        // stitches, far less extra thread than Tier-4 sparse zigzag).
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="20mm" viewBox="0 0 30 20">
            <path id="ba_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="2.2" d="M10 15 L10 2"/>
            <path id="bc_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="2.2" d="M10.2 15 L24 15"/>
        </svg>"##;
        let shapes = crate::document::Document::from_svg(svg, "satin_ab", None)
            .unwrap()
            .shapes;
        let mut opt = PlanOptions {
            record_fill_routes: true,
            short_travel: false,
            ..PlanOptions::default()
        };
        let baseline = super::super::plan("satin_ab", &shapes, &opt);
        assert!(baseline.trim_count() >= 1);
        opt.retrace_limit = 500.0;
        let optimized = optimize_joint("satin_ab", &shapes, &opt, baseline);
        assert_eq!(optimized.trim_count(), 0);
        assert!(
            !optimized.travels.iter().any(|t| t.how == TravelHow::Retrace),
            "Tier-2 Auto-Branching should solve B->A->B->C with buried center-run before Tier-4 Retrace"
        );
    }

    #[test]
    fn satin_i_beam_gong_sews_zero_trims_purely_in_tier2_buried_branching() {
        // Classic `工` (I-beam) shape: top bar + center vertical stem + bottom bar.
        // Tier-2 Satin Auto-Branching splits top bar at M1=(14,4) (sew L1->M1,
        // buried center-run M1->R1, reverse satin R1->M1), sews stem M1->M2,
        // and enters bottom bar at M2=(14,20) (buried center-run M2->L2, satin
        // L2->M2->R2): 0 trims, 0 Tier-4 surface retraces, pure single-layer satin!
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="28mm" height="24mm" viewBox="0 0 28 24">
            <path id="top_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="1.6" d="M4 4 L24 4"/>
            <path id="stem_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="1.6" d="M14 4.2 L14 19.8"/>
            <path id="bot_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="1.6" d="M4 20 L24 20"/>
        </svg>"##;
        let shapes = crate::document::Document::from_svg(svg, "gong", None)
            .unwrap()
            .shapes;
        let mut opt = PlanOptions {
            record_fill_routes: true,
            short_travel: false,
            ..PlanOptions::default()
        };
        let baseline = super::super::plan("gong", &shapes, &opt);
        assert!(baseline.trim_count() >= 1, "baseline 工 trims at top T-junction");
        opt.retrace_limit = 500.0;
        let optimized = optimize_joint("gong", &shapes, &opt, baseline);
        assert_eq!(optimized.trim_count(), 0, "工 should sew with 0 trims");
        assert!(
            !optimized.travels.iter().any(|t| t.how == TravelHow::Retrace),
            "工 should be solved 100% by Tier-2 buried auto-branching without Tier-4 Retrace"
        );
    }

    #[test]
    fn satin_sparse_zigzag_return_catches_already_sewn_spine_as_last_resort() {
        // Spine B=(10,24)->A=(10,2) sewn first, then branch1 exits at mid-spine
        // y=10 (handled by Tier-2!) and ends at (10,10) after auto-branching,
        // wait — next branch2 starts further down the ALREADY-SEWN spine at
        // y=20! Since spine was already sewn, Tier-4 sparse zigzag return
        // glides invisibly along the satin grain from y=10 to y=20 with 0 trims.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="28mm" viewBox="0 0 30 28">
            <path id="spine_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="2.2" d="M10 24 L10 2"/>
            <path id="b1_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="2.2" d="M10.2 10 L22 10"/>
            <path id="b2_satin_ul=none" fill="none" stroke="#1e5c24" stroke-width="2.2" d="M10.2 20 L22 20"/>
        </svg>"##;
        let shapes = crate::document::Document::from_svg(svg, "satin_comb", None)
            .unwrap()
            .shapes;
        let mut opt = PlanOptions {
            record_fill_routes: true,
            short_travel: false,
            ..PlanOptions::default()
        };
        let baseline = super::super::plan("satin_comb", &shapes, &opt);
        assert!(baseline.trim_count() >= 2);
        opt.retrace_limit = 500.0;
        let optimized = optimize_joint("satin_comb", &shapes, &opt, baseline);
        assert_eq!(
            optimized.trim_count(),
            0,
            "comb satin should combine Tier-2 auto-branching + Tier-4 sparse return to reach 0 trims"
        );
        assert!(
            optimized.travels.iter().any(|t| t.how == TravelHow::Retrace),
            "second branch along already-sewn spine should use Tier-4 sparse zigzag return"
        );
    }

    #[test]
    fn pure_run_cross_object_retrace_joins_t_branch_without_cover_zone() {
        // Three pure running strokes forming a T-branch with NO fills at all.
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="36mm" height="24mm" viewBox="0 0 36 24">
            <path id="stem_run" fill="none" stroke="#1e5c24" stroke-width="0.5" d="M4 14 L16 14"/>
            <path id="up_run" fill="none" stroke="#1e5c24" stroke-width="0.5" d="M16 14 L16 3"/>
            <path id="right_run" fill="none" stroke="#1e5c24" stroke-width="0.5" d="M16 14 L32 14"/>
        </svg>"##;
        let shapes = crate::document::Document::from_svg(svg, "run_t", None)
            .unwrap()
            .shapes;
        let mut opt = PlanOptions {
            record_fill_routes: true,
            ..PlanOptions::default()
        };
        let baseline = super::super::plan("run_t", &shapes, &opt);
        assert!(baseline.trim_count() >= 1, "T-branch runs trim without retrace");
        opt.retrace_limit = 500.0;
        let optimized = optimize_joint("run_t", &shapes, &opt, baseline);
        assert_eq!(
            optimized.trim_count(),
            0,
            "Tier-3a pure-run cross-object retrace should join the T-branch with 0 trims"
        );
    }
}
