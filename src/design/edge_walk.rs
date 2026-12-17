//! Camouflaged inset edge-walk along already-sewn same-color fills (Tier 3b)
//! and unified multi-hop bridging across inset fill edges + future cover zones
//! (Tier 3c).
//!
//! When a needle needs to move between lobes of a concave fill or between
//! same-color regions and no zero-overhead / buried-underlay path exists,
//! walking a single running stitch tucked ~0.25 mm inside the fill's rolled
//! edge (where an edge-run underlay naturally lives) avoids both trimming and
//! visible cross-grain surface travel.

use super::{FillRule, P, Polyline, Zone, segment_inside};
use crate::boolean;
use crate::geom::{Bounds, point_inside, polyline_length, resample_keep_corners};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

const PRIMARY_INSET: f64 = 2.5; // 0.25 mm inside the fill border
const NARROW_INSET: f64 = 1.2; // 0.12 mm fallback for narrow lobes
const STEP_LEN: f64 = 25.0; // 2.5 mm running stitch along the inset edge

pub(super) struct EdgeRails {
    outer: Vec<Polyline>,
    rule: FillRule,
    /// Slightly grown outline (+0.15 mm) for pull-compensated fill endpoints,
    /// while still rejecting hops across open notches or fabric gaps.
    contain: Vec<Polyline>,
    primary: Vec<Polyline>,
    primary_inset: f64,
    narrow: Vec<Polyline>,
    narrow_inset: f64,
    bounds: Bounds,
    multi_graph: std::cell::OnceCell<Option<MultiRingGraph>>,
}

struct MultiRingGraph {
    pts: Vec<P>,
    /// `(neighbor, weighted_cost)`
    edges: Vec<Vec<(usize, f64)>>,
    inset: f64,
}

impl EdgeRails {
    #[cfg(test)]
    pub(super) fn from_area(rings: &[Polyline], rule: FillRule) -> Option<Self> {
        Self::from_area_with_feather(rings, rule, 0.0)
    }

    /// Build inset edge-walk rails for a fill. When `feather_units > 0`, the
    /// rail is tucked deeper into the solid interior core (remembering that
    /// feather depth ramps smoothly to 0 on narrow strips) so travel stays
    /// hidden behind the feathered teeth while still connecting concave lobes.
    pub(super) fn from_area_with_feather(
        rings: &[Polyline],
        rule: FillRule,
        feather_units: f64,
    ) -> Option<Self> {
        if rings.is_empty() {
            return None;
        }
        let mut bounds = Bounds::empty();
        for &p in rings.iter().flatten() {
            bounds.add(p);
        }
        if bounds.is_empty() {
            return None;
        }
        let f = feather_units.max(0.0);
        let primary_inset = PRIMARY_INSET + f * 0.55;
        let narrow_inset = if f > 0.0 {
            PRIMARY_INSET + f * 0.28
        } else {
            NARROW_INSET
        };
        let primary = boolean::offset(rings, rule, -primary_inset);
        let narrow = boolean::offset(rings, rule, -narrow_inset);
        if primary.is_empty() && narrow.is_empty() {
            return None;
        }
        let contain = boolean::offset(rings, rule, 1.5);
        Some(Self {
            outer: rings.to_vec(),
            rule,
            contain,
            primary,
            primary_inset,
            narrow,
            narrow_inset,
            bounds,
            multi_graph: std::cell::OnceCell::new(),
        })
    }

    fn contains_segment(&self, a: P, b: P) -> bool {
        if !self.contain.is_empty() {
            segment_inside(&self.contain, FillRule::NonZero, a, b, 0.5)
        } else {
            segment_inside(&self.outer, self.rule, a, b, 0.5)
        }
    }

    fn contains_point(&self, p: P) -> bool {
        if !self.contain.is_empty() {
            point_inside(&self.contain, FillRule::NonZero, p)
        } else {
            point_inside(&self.outer, self.rule, p)
        }
    }

    /// Walk along the 0.25 mm (or 0.12 mm fallback) inset perimeter of this
    /// fill from `from` to `to`, strictly staying inside the fill outline.
    /// Returns a polyline ending at `to`.
    pub(super) fn route(&self, from: P, to: P, limit: f64, hop: f64) -> Option<Polyline> {
        let mut best: Option<(f64, Polyline)> = None;
        for (rings, inset) in [
            (&self.primary, self.primary_inset),
            (&self.narrow, self.narrow_inset),
        ] {
            let attach = inset + hop.max(5.0);
            for ring in rings {
                if ring.len() < 3 {
                    continue;
                }
                let Some((da, ia, ta, pa)) = closest_on_ring(ring, from) else {
                    continue;
                };
                if da > attach || !self.contains_segment(from, pa) {
                    continue;
                }
                let Some((db, ib, tb, pb)) = closest_on_ring(ring, to) else {
                    continue;
                };
                if db > attach || !self.contains_segment(pb, to) {
                    continue;
                }
                for cw in [true, false] {
                    let arc = extract_ring_arc(ring, ia, ta, pa, ib, tb, pb, cw);
                    let arc_len = polyline_length(&arc);
                    let budget = best.as_ref().map_or(limit, |b| b.0);
                    if da + arc_len + db > budget {
                        continue;
                    }
                    let mut way = resample_keep_corners(&arc, STEP_LEN);
                    if !way.windows(2).all(|w| self.contains_segment(w[0], w[1])) {
                        continue;
                    }
                    way.push(to);
                    let total = from.dist(way[0]) + polyline_length(&way);
                    if total <= budget {
                        best = Some((total, way));
                    }
                }
            }
            if best.is_some() {
                break;
            }
        }
        if let Some((_, path)) = best {
            return Some(path);
        }
        // Multi-ring fallback (e.g. Tatami fill with carved holes): route across
        // outer rim + hole rims via shortest interior bridges so any connected
        // holed fill can sew with 0 internal trims.
        self.route_multi_ring(from, to, limit, hop)
    }

    fn build_multi_ring_graph(&self) -> Option<MultiRingGraph> {
        let (rings, inset) = if self.primary.len() >= 2 {
            (&self.primary[..], self.primary_inset)
        } else if self.narrow.len() >= 2 {
            (&self.narrow[..], self.narrow_inset)
        } else {
            return None;
        };

        let mut pts: Vec<P> = Vec::new();
        let mut edges: Vec<Vec<(usize, f64)>> = Vec::new();
        let mut ring_ranges: Vec<(usize, usize)> = Vec::new();
        let mut ring_bounds: Vec<Bounds> = Vec::new();

        for ring in rings {
            if ring.len() < 3 {
                continue;
            }
            let mut closed = ring.clone();
            closed.push(ring[0]);
            let mut sampled = resample_keep_corners(&closed, STEP_LEN);
            if sampled.len() >= 2 && sampled.first() == sampled.last() {
                sampled.pop();
            }
            if sampled.len() < 3 {
                continue;
            }
            let base = pts.len();
            let m = sampled.len();
            let mut b = Bounds::empty();
            for &q in &sampled {
                b.add(q);
                pts.push(q);
                edges.push(Vec::new());
            }
            for k in 0..m {
                let u = base + k;
                let v = base + (k + 1) % m;
                if self.contains_segment(pts[u], pts[v]) {
                    let w = pts[u].dist(pts[v]);
                    edges[u].push((v, w));
                    edges[v].push((u, w));
                }
            }
            ring_ranges.push((base, base + m));
            ring_bounds.push(b);
        }

        if ring_ranges.len() < 2 {
            return None;
        }

        // Connect each ring to its k-nearest neighbor rings (by bbox gap) plus
        // the largest outer ring (index 0) so even 30+ hole fills build in < 5 ms.
        // Weight 2.5x encourages hugging edges/hole rims and only crossing narrow necks.
        const BRIDGE_WEIGHT: f64 = 2.5;
        let bbox_gap = |a: &Bounds, b: &Bounds| -> f64 {
            let dx = (a.min.x - b.max.x).max(b.min.x - a.max.x).max(0.0);
            let dy = (a.min.y - b.max.y).max(b.min.y - a.max.y).max(0.0);
            dx.hypot(dy)
        };
        let nr = ring_ranges.len();
        let mut pairs_to_connect: Vec<(usize, usize)> = Vec::with_capacity(nr * 5);
        for ra in 0..nr {
            let mut neighbors: Vec<(f64, usize)> = (0..nr)
                .filter(|&rb| rb != ra)
                .map(|rb| (bbox_gap(&ring_bounds[ra], &ring_bounds[rb]), rb))
                .collect();
            neighbors.sort_by(|x, y| x.0.total_cmp(&y.0));
            for &(_, rb) in neighbors.iter().take(4) {
                let pair = if ra < rb { (ra, rb) } else { (rb, ra) };
                pairs_to_connect.push(pair);
            }
            if ra > 0 {
                pairs_to_connect.push((0, ra));
            }
        }
        pairs_to_connect.sort_unstable();
        pairs_to_connect.dedup();

        let mut cands: Vec<(f64, usize, usize)> = Vec::new();
        for (ra, rb) in pairs_to_connect {
            let (a0, a1) = ring_ranges[ra];
            let (b0, b1) = ring_ranges[rb];
            cands.clear();
            for u in a0..a1 {
                let pu = pts[u];
                for v in b0..b1 {
                    let d2 = (pu.x - pts[v].x).powi(2) + (pu.y - pts[v].y).powi(2);
                    cands.push((d2, u, v));
                }
            }
            let take = cands.len().min(8);
            if take == 0 {
                continue;
            }
            if take < cands.len() {
                cands.select_nth_unstable_by(take - 1, |x, y| x.0.total_cmp(&y.0));
                cands.truncate(take);
            }
            cands.sort_by(|x, y| x.0.total_cmp(&y.0));

            let max_bridges = if ra == 0 { 2 } else { 1 };
            let mut accepted: Vec<(usize, usize)> = Vec::new();
            for &(d2, u, v) in &cands {
                // Avoid long visible diagonal bridges (> 7.0 mm) across already-sewn
                // Tatami face rows; only bridge tight necks <= 7.0 mm between rings.
                if d2 > 70.0 * 70.0 {
                    break;
                }
                if accepted.len() >= max_bridges {
                    break;
                }
                if accepted.iter().any(|&(au, av)| {
                    pts[u].dist(pts[au]) < STEP_LEN * 2.0 && pts[v].dist(pts[av]) < STEP_LEN * 2.0
                }) {
                    continue;
                }
                if self.contains_segment(pts[u], pts[v]) {
                    let w = d2.sqrt() * BRIDGE_WEIGHT;
                    edges[u].push((v, w));
                    edges[v].push((u, w));
                    accepted.push((u, v));
                }
            }
        }

        Some(MultiRingGraph { pts, edges, inset })
    }

    fn route_multi_ring(&self, from: P, to: P, limit: f64, hop: f64) -> Option<Polyline> {
        let graph = self
            .multi_graph
            .get_or_init(|| self.build_multi_ring_graph())
            .as_ref()?;
        let n = graph.pts.len();
        if n == 0 {
            return None;
        }
        const BRIDGE_WEIGHT: f64 = 2.5;
        let attach = graph.inset + hop.max(5.0);
        let start_node = n;
        let goal_node = n + 1;

        let mut start_edges: Vec<(usize, f64)> = Vec::new();
        let mut goal_edges: Vec<(usize, f64)> = Vec::new();
        let mut far_start: Vec<(f64, usize)> = Vec::new();
        let mut far_goal: Vec<(f64, usize)> = Vec::new();

        for (u, &pu) in graph.pts.iter().enumerate() {
            let df = from.dist(pu);
            if df <= attach {
                if self.contains_segment(from, pu) {
                    start_edges.push((u, df));
                }
            } else if df <= 25.0 {
                far_start.push((df, u));
            }
            let dt = pu.dist(to);
            if dt <= attach {
                if self.contains_segment(pu, to) {
                    goal_edges.push((u, dt));
                }
            } else if dt <= 25.0 {
                far_goal.push((dt, u));
            }
        }

        if start_edges.len() < 2 && !far_start.is_empty() {
            far_start.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut added = 0;
            for (d, u) in far_start.into_iter().take(16) {
                if self.contains_segment(from, graph.pts[u]) {
                    start_edges.push((u, d * BRIDGE_WEIGHT));
                    added += 1;
                    if added >= 4 {
                        break;
                    }
                }
            }
        }
        if goal_edges.len() < 2 && !far_goal.is_empty() {
            far_goal.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut added = 0;
            for (d, u) in far_goal.into_iter().take(16) {
                if self.contains_segment(graph.pts[u], to) {
                    goal_edges.push((u, d * BRIDGE_WEIGHT));
                    added += 1;
                    if added >= 4 {
                        break;
                    }
                }
            }
        }
        if start_edges.is_empty() || goal_edges.is_empty() {
            return None;
        }

        // Index goal weights by vertex for O(1) lookup during Dijkstra.
        let mut to_goal = vec![f64::INFINITY; n];
        for (u, w) in goal_edges {
            if w < to_goal[u] {
                to_goal[u] = w;
            }
        }

        let max_weighted = limit * BRIDGE_WEIGHT;
        let mut dist = vec![f64::INFINITY; n + 2];
        let mut prev: Vec<Option<usize>> = vec![None; n + 2];
        let mut heap: BinaryHeap<(Reverse<u64>, usize)> = BinaryHeap::new();
        dist[start_node] = 0.0;
        heap.push((Reverse(0), start_node));

        while let Some((Reverse(cost_bits), u)) = heap.pop() {
            let cost = f64::from_bits(cost_bits);
            if cost > dist[u] || cost > max_weighted {
                continue;
            }
            if u == goal_node {
                break;
            }
            if u == start_node {
                for &(v, w) in &start_edges {
                    let next = cost + w;
                    if next < dist[v] && next <= max_weighted {
                        dist[v] = next;
                        prev[v] = Some(u);
                        heap.push((Reverse(next.to_bits()), v));
                    }
                }
            } else {
                if to_goal[u].is_finite() {
                    let next = cost + to_goal[u];
                    if next < dist[goal_node] && next <= max_weighted {
                        dist[goal_node] = next;
                        prev[goal_node] = Some(u);
                        heap.push((Reverse(next.to_bits()), goal_node));
                    }
                }
                for &(v, w) in &graph.edges[u] {
                    let next = cost + w;
                    if next < dist[v] && next <= max_weighted {
                        dist[v] = next;
                        prev[v] = Some(u);
                        heap.push((Reverse(next.to_bits()), v));
                    }
                }
            }
        }

        if !dist[goal_node].is_finite() {
            return None;
        }

        let mut chain = Vec::new();
        let mut cur = goal_node;
        while cur != start_node {
            chain.push(cur);
            cur = prev[cur]?;
        }
        chain.reverse();

        // Build running-stitch polyline with every hop <= STEP_LEN (2.5 mm).
        let mut raw = Vec::with_capacity(chain.len() + 1);
        raw.push(from);
        for node in chain {
            raw.push(if node == goal_node {
                to
            } else {
                graph.pts[node]
            });
        }
        let mut way = resample_keep_corners(&raw, STEP_LEN);
        if !way.is_empty() && way[0].dist(from) <= 1e-6 {
            way.remove(0);
        }
        if way.is_empty() {
            return None;
        }
        if way.last().is_none_or(|p| p.dist(to) > 1e-6) {
            way.push(to);
        }
        let total = from.dist(way[0]) + polyline_length(&way);
        (total <= limit).then_some(way)
    }

    fn active_rings(&self) -> (&[Polyline], f64) {
        if !self.primary.is_empty() {
            (&self.primary, self.primary_inset)
        } else {
            (&self.narrow, self.narrow_inset)
        }
    }
}

/// Project `p` onto the closed polygon `ring`, returning `(dist, seg_idx, t, proj)`.
fn closest_on_ring(ring: &[P], p: P) -> Option<(f64, usize, f64, P)> {
    let n = ring.len();
    if n < 2 {
        return None;
    }
    let mut best: Option<(f64, usize, f64, P)> = None;
    for i in 0..n {
        let a = ring[i];
        let b = ring[(i + 1) % n];
        let d = b - a;
        let len2 = d.x * d.x + d.y * d.y;
        let t = if len2 <= 1e-12 {
            0.0
        } else {
            (((p.x - a.x) * d.x + (p.y - a.y) * d.y) / len2).clamp(0.0, 1.0)
        };
        let proj = a.lerp(b, t);
        let dist = p.dist(proj);
        if best.is_none_or(|b| dist < b.0) {
            best = Some((dist, i, t, proj));
        }
    }
    best
}

/// Extract the polyline arc around closed `ring` from `(ia, ta, pa)` to
/// `(ib, tb, pb)` in either forward (`cw = true`) or reverse (`cw = false`) order.
#[allow(clippy::too_many_arguments)]
fn extract_ring_arc(
    ring: &[P],
    ia: usize,
    ta: f64,
    pa: P,
    ib: usize,
    tb: f64,
    pb: P,
    forward: bool,
) -> Polyline {
    let n = ring.len();
    let mut arc = vec![pa];
    if ia == ib && ((forward && ta <= tb) || (!forward && ta >= tb)) {
        if pa.dist(pb) > 1e-6 {
            arc.push(pb);
        }
        return arc;
    }
    if forward {
        let mut idx = (ia + 1) % n;
        let stop = (ib + 1) % n;
        loop {
            let v = ring[idx];
            if arc.last().is_some_and(|l| l.dist(v) > 1e-6) {
                arc.push(v);
            }
            if idx == ib {
                break;
            }
            idx = (idx + 1) % n;
            if idx == stop {
                break;
            }
        }
    } else {
        let mut idx = ia;
        loop {
            let v = ring[idx];
            if arc.last().is_some_and(|l| l.dist(v) > 1e-6) {
                arc.push(v);
            }
            if idx == (ib + 1) % n {
                break;
            }
            idx = (idx + n - 1) % n;
            if idx == ia {
                break;
            }
        }
    }
    if arc.last().is_some_and(|l| l.dist(pb) > 1e-6) {
        arc.push(pb);
    }
    arc
}

/// Unified Tier-3c multi-hop bridge combining already-sewn same-color fill
/// inset edges (`fills`) and optional future cover (`zone`).
/// Prefers buried `zone` hops (weight 1.0) over camouflaged edge-walk (weight 1.25).
pub(super) fn multi_hop_bridge(
    fills: &[&EdgeRails],
    zone: Option<&Zone>,
    from: P,
    to: P,
    limit: f64,
    hop: f64,
) -> Option<Polyline> {
    if fills.is_empty() {
        return None;
    }
    let relevant: Vec<&EdgeRails> = fills
        .iter()
        .copied()
        .filter(|f| {
            let b = &f.bounds;
            let near = |p: P| {
                let dx = if p.x < b.min.x {
                    b.min.x - p.x
                } else if p.x > b.max.x {
                    p.x - b.max.x
                } else {
                    0.0
                };
                let dy = if p.y < b.min.y {
                    b.min.y - p.y
                } else if p.y > b.max.y {
                    p.y - b.max.y
                } else {
                    0.0
                };
                dx.hypot(dy) <= limit
            };
            near(from) || near(to)
        })
        .collect();
    if relevant.is_empty() {
        return None;
    }

    // Node 0 = `from`, Node 1 = `to`, Node 2.. = sampled inset ring vertices.
    const START: usize = 0;
    const GOAL: usize = 1;
    let mut pts = vec![from, to];
    let mut owner: Vec<Option<usize>> = vec![None, None];
    let mut edges: Vec<Vec<(usize, f64, Option<usize>)>> = vec![Vec::new(), Vec::new()];
    let mut zone_legs: Vec<Polyline> = Vec::new();

    for (fi, fill) in relevant.iter().enumerate() {
        let (rings, inset) = fill.active_rings();
        let attach = inset + hop.max(5.0);
        for ring in rings {
            if ring.len() < 3 {
                continue;
            }
            let mut closed = ring.clone();
            closed.push(ring[0]);
            let mut sampled = resample_keep_corners(&closed, STEP_LEN);
            if sampled.len() >= 2 && sampled.first() == sampled.last() {
                sampled.pop();
            }
            if sampled.len() < 3 {
                continue;
            }
            let base = pts.len();
            let m = sampled.len();
            for &q in &sampled {
                pts.push(q);
                owner.push(Some(fi));
                edges.push(Vec::new());
            }
            for k in 0..m {
                let u = base + k;
                let v = base + (k + 1) % m;
                if fill.contains_segment(pts[u], pts[v]) {
                    let w = pts[u].dist(pts[v]) * 1.25;
                    edges[u].push((v, w, None));
                    edges[v].push((u, w, None));
                }
            }
            // Direct attachments from START / to GOAL onto this ring.
            for k in 0..m {
                let u = base + k;
                let df = from.dist(pts[u]);
                if df <= attach && fill.contains_segment(from, pts[u]) {
                    edges[START].push((u, df * 1.25, None));
                }
                let dt = pts[u].dist(to);
                if dt <= attach && fill.contains_segment(pts[u], to) {
                    edges[u].push((GOAL, dt * 1.25, None));
                }
            }
        }
    }

    let n = pts.len();
    if n <= 2 {
        return None;
    }

    // Touching / overlapping same-color fill transitions.
    let switch_gap = hop + 6.0;
    for i in 2..n {
        let fi = owner[i].unwrap();
        for j in (i + 1)..n {
            let fj = owner[j].unwrap();
            if fi == fj {
                continue;
            }
            let d = pts[i].dist(pts[j]);
            if d <= switch_gap {
                let mid = pts[i].lerp(pts[j], 0.5);
                if relevant[fi].contains_point(mid) || relevant[fj].contains_point(mid) {
                    let w = d * 1.25;
                    edges[i].push((j, w, None));
                    edges[j].push((i, w, None));
                }
            }
        }
    }

    // Optional buried `zone` legs bridging START -> ring portals and ring portals -> GOAL.
    if let Some(z) = zone {
        let mut from_portals: Vec<(f64, usize)> = (2..n)
            .map(|i| (from.dist(pts[i]), i))
            .filter(|&(d, _)| d <= limit)
            .collect();
        from_portals.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(_, i) in from_portals.iter().take(6) {
            if let Some(leg) = z.route_from(from, pts[i], limit, hop) {
                let len = from.dist(leg[0]) + polyline_length(&leg);
                let leg_id = zone_legs.len();
                zone_legs.push(leg);
                edges[START].push((i, len, Some(leg_id)));
            }
        }
        let mut to_portals: Vec<(f64, usize)> = (2..n)
            .map(|i| (pts[i].dist(to), i))
            .filter(|&(d, _)| d <= limit)
            .collect();
        to_portals.sort_by(|a, b| a.0.total_cmp(&b.0));
        for &(_, i) in to_portals.iter().take(6) {
            if let Some(leg) = z.route_from(pts[i], to, limit, hop) {
                let len = pts[i].dist(leg[0]) + polyline_length(&leg);
                let leg_id = zone_legs.len();
                zone_legs.push(leg);
                edges[i].push((GOAL, len, Some(leg_id)));
            }
        }
    }

    // Dijkstra from START to GOAL.
    let max_weighted = limit * 1.3;
    let mut dist = vec![f64::INFINITY; n];
    let mut prev: Vec<Option<(usize, Option<usize>)>> = vec![None; n];
    let mut heap: BinaryHeap<(Reverse<u64>, usize)> = BinaryHeap::new();
    dist[START] = 0.0;
    heap.push((Reverse(0), START));
    while let Some((Reverse(cost_bits), u)) = heap.pop() {
        let cost = f64::from_bits(cost_bits);
        if cost > dist[u] || cost > max_weighted {
            continue;
        }
        if u == GOAL {
            break;
        }
        for &(v, w, leg) in &edges[u] {
            let next = cost + w;
            if next < dist[v] && next <= max_weighted {
                dist[v] = next;
                prev[v] = Some((u, leg));
                heap.push((Reverse(next.to_bits()), v));
            }
        }
    }
    if !dist[GOAL].is_finite() {
        return None;
    }

    // Reconstruct path (excluding `from`, ending at `to`).
    let mut chain = Vec::new();
    let mut cur = GOAL;
    while cur != START {
        let (p, leg) = prev[cur]?;
        chain.push((cur, leg));
        cur = p;
    }
    chain.reverse();
    let mut out = Vec::new();
    for (node, leg) in chain {
        if let Some(leg_id) = leg {
            out.extend(zone_legs[leg_id].iter().copied());
        } else {
            out.push(pts[node]);
        }
    }
    if out.is_empty() {
        return None;
    }
    let total = from.dist(out[0]) + polyline_length(&out);
    (total <= limit).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inset_edge_walk_hugs_u_shape_perimeter_without_crossing_notch() {
        // Concave U-shape: left leg x=0..60, right leg x=120..180, bottom bar y=0..60,
        // deep open notch x=60..120, y=60..180.
        let ring = vec![
            P::new(0.0, 0.0),
            P::new(180.0, 0.0),
            P::new(180.0, 180.0),
            P::new(120.0, 180.0),
            P::new(120.0, 60.0),
            P::new(60.0, 60.0),
            P::new(60.0, 180.0),
            P::new(0.0, 180.0),
        ];
        let rails = EdgeRails::from_area(&[ring], FillRule::NonZero).unwrap();
        let from = P::new(58.0, 170.0); // tip of left leg
        let to = P::new(122.0, 170.0); // tip of right leg
        let path = rails.route(from, to, 600.0, 10.0).unwrap();
        assert_eq!(path.last(), Some(&to));
        // Must dip down around the bottom of the notch (y <= 60), NEVER bridge
        // straight across the open notch (60 < x < 120 && y > 65)!
        assert!(
            path.iter().any(|p| p.y <= 60.0),
            "edge walk must go around the bottom bar of the U-shape"
        );
        assert!(
            !path.iter().any(|p| p.x > 63.0 && p.x < 117.0 && p.y > 63.0),
            "edge walk must never enter the open notch"
        );
    }

    #[test]
    fn multi_ring_edge_walk_bridges_hole_to_hole_and_outer_to_hole_without_entering_holes() {
        // 30 mm x 20 mm Tatami rectangle with two 6 mm x 6 mm carved holes (EvenOdd).
        let outer = vec![
            P::new(0.0, 0.0),
            P::new(300.0, 0.0),
            P::new(300.0, 200.0),
            P::new(0.0, 200.0),
        ];
        let hole_a = vec![
            P::new(60.0, 70.0),
            P::new(120.0, 70.0),
            P::new(120.0, 130.0),
            P::new(60.0, 130.0),
        ];
        let hole_b = vec![
            P::new(180.0, 70.0),
            P::new(240.0, 70.0),
            P::new(240.0, 130.0),
            P::new(180.0, 130.0),
        ];
        let rails = EdgeRails::from_area(&[outer, hole_a, hole_b], FillRule::EvenOdd).unwrap();
        let in_hole = |p: P| {
            (p.x > 62.0 && p.x < 118.0 && p.y > 72.0 && p.y < 128.0)
                || (p.x > 182.0 && p.x < 238.0 && p.y > 72.0 && p.y < 128.0)
        };

        // Case 1: hole A rim -> hole B rim
        let from_a = P::new(58.0, 100.0);
        let to_b = P::new(242.0, 100.0);
        let path_ab = rails
            .route(from_a, to_b, 400.0, 10.0)
            .expect("hole-to-hole edge walk must find an interior route");
        assert_eq!(path_ab.last(), Some(&to_b));
        assert!(
            !path_ab.iter().any(|&p| in_hole(p)),
            "hole-to-hole path must stay outside both carved holes"
        );

        // Case 2: outer boundary -> hole B rim
        let from_outer = P::new(5.0, 100.0);
        let path_ob = rails
            .route(from_outer, to_b, 400.0, 10.0)
            .expect("outer-to-hole edge walk must find an interior route");
        assert_eq!(path_ob.last(), Some(&to_b));
        assert!(
            !path_ob.iter().any(|&p| in_hole(p)),
            "outer-to-hole path must stay outside both carved holes"
        );
    }
}
