//! A graph of exact lines that this thread already stitched. Intersections
//! are switches. Cut jumps are absent because each input run is separate.

use super::{RetracedConnection, Run, TravelHow};
use crate::geom::{P, Polyline, cross, polyline_length};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

const GRID: f64 = 20.0;
const EPS: f64 = 1e-7;

#[derive(Clone, Copy)]
struct Segment {
    a: P,
    b: P,
}

impl Segment {
    fn at(self, p: P) -> Option<f64> {
        let d = self.b - self.a;
        let t = (p - self.a).dot(d) / d.dot(d);
        ((-EPS..=1.0 + EPS).contains(&t) && self.a.lerp(self.b, t).dist(p) <= EPS)
            .then_some(t.clamp(0.0, 1.0))
    }

    fn intersections(self, other: Self) -> Vec<(f64, f64, P)> {
        let u = self.b - self.a;
        let v = other.b - other.a;
        let denom = cross(u, v);
        if denom.abs() > EPS {
            let delta = other.a - self.a;
            let x = cross(delta, v) / denom;
            let y = cross(delta, u) / denom;
            return if (-EPS..=1.0 + EPS).contains(&x) && (-EPS..=1.0 + EPS).contains(&y) {
                let x = x.clamp(0.0, 1.0);
                vec![(x, y.clamp(0.0, 1.0), self.a.lerp(self.b, x))]
            } else {
                Vec::new()
            };
        }
        let mut shared = Vec::new();
        for p in [self.a, self.b, other.a, other.b] {
            if let (Some(x), Some(y)) = (self.at(p), other.at(p)) {
                shared.push((x, y, p));
            }
        }
        shared
    }

    fn cells(self) -> impl Iterator<Item = (i32, i32)> {
        let cell = |x: f64| (x / GRID).floor() as i32;
        let x0 = cell(self.a.x.min(self.b.x));
        let x1 = cell(self.a.x.max(self.b.x));
        let y0 = cell(self.a.y.min(self.b.y));
        let y1 = cell(self.a.y.max(self.b.y));
        (x0..=x1).flat_map(move |x| (y0..=y1).map(move |y| (x, y)))
    }
}

#[derive(Default)]
struct SewnGraph {
    points: Vec<P>,
    edges: Vec<Vec<(usize, f64)>>,
}

impl SewnGraph {
    fn build(segments: &[Segment]) -> Self {
        let mut graph = Self::default();
        let mut cells: HashMap<_, Vec<usize>> = HashMap::new();
        let mut nodes = HashMap::new();
        let mut node = |point: P| {
            let key = [
                (point.x / EPS).round() as i64,
                (point.y / EPS).round() as i64,
            ];
            *nodes.entry(key).or_insert_with(|| {
                graph.points.push(point);
                graph.points.len() - 1
            })
        };
        let mut joints = Vec::with_capacity(segments.len());
        for &segment in segments {
            joints.push(vec![(0.0, node(segment.a)), (1.0, node(segment.b))]);
        }
        for (i, &segment) in segments.iter().enumerate() {
            let mut neighbors = Vec::new();
            for cell in segment.cells() {
                let members = cells.entry(cell).or_default();
                neighbors.extend(members.iter().copied());
                members.push(i);
            }
            neighbors.sort_unstable();
            neighbors.dedup();
            for j in neighbors {
                for (t, u, p) in segment.intersections(segments[j]) {
                    let id = node(p);
                    joints[i].push((t, id));
                    joints[j].push((u, id));
                }
            }
        }
        graph.edges.resize_with(graph.points.len(), Vec::new);
        let mut visits = HashMap::<(usize, usize), usize>::new();
        for mut joints in joints {
            joints.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            for pair in joints.windows(2) {
                let (a, b) = (pair[0].1, pair[1].1);
                if a != b {
                    *visits.entry((a.min(b), a.max(b))).or_default() += 1;
                }
            }
        }
        for ((a, b), count) in visits {
            // The first use is the original stitch. A second use in
            // the existing prefix already spent this edge's retrace.
            if count == 1 {
                let d = graph.points[a].dist(graph.points[b]);
                graph.edges[a].push((b, d));
                graph.edges[b].push((a, d));
            }
        }
        for edges in &mut graph.edges {
            edges.sort_unstable_by_key(|&(end, _)| end);
        }
        graph
    }

    fn shortest(&self, start: usize, limit: f64) -> (Vec<f64>, Vec<usize>) {
        let mut dist = vec![f64::INFINITY; self.points.len()];
        let mut via = vec![start; self.points.len()];
        dist[start] = 0.0;
        let mut queue = BinaryHeap::from([Reverse((0, start))]);
        while let Some(Reverse((key, i))) = queue.pop() {
            if key != dist[i].to_bits() {
                continue;
            }
            for &(j, length) in &self.edges[i] {
                let cost = dist[i] + length;
                if cost <= limit && cost < dist[j] {
                    dist[j] = cost;
                    via[j] = i;
                    queue.push(Reverse((cost.to_bits(), j)));
                }
            }
        }
        (dist, via)
    }

    fn route(
        &self,
        start: usize,
        mut end: usize,
        via: &[usize],
        min_stitch: f64,
    ) -> Option<Polyline> {
        let mut path = vec![self.points[end]];
        while end != start {
            end = via[end];
            path.push(self.points[end]);
        }
        path.reverse();
        // A graph switch may divide a stitch. Drop only collinear positions
        // and retain every real corner, so we do not skip onto bare cloth.
        let mut corners: Polyline = Vec::new();
        for p in path {
            while corners.len() >= 2 {
                let a = corners[corners.len() - 2];
                let b = corners[corners.len() - 1];
                let (u, v) = (b - a, p - b);
                if cross(u, v).abs() > EPS || u.dot(v) < 0.0 {
                    break;
                }
                corners.pop();
            }
            corners.push(p);
        }
        let mut stitches = Vec::new();
        for pair in corners.windows(2) {
            let length = pair[0].dist(pair[1]);
            let n = (length / 30.0_f64.max(min_stitch)).ceil() as usize;
            if length / (n as f64) < min_stitch {
                return None;
            }
            stitches.extend((1..=n).map(|i| pair[0].lerp(pair[1], i as f64 / n as f64)));
        }
        Some(stitches)
    }
}

/// Try a route across earlier stitched runs of this color. Candidate exits
/// are ordered by a lower bound on length. Their final leg still has to pass
/// the real planner's checks for a covered connection.
pub(super) fn connect(
    earlier: &[Run],
    current: &[P],
    target: P,
    limit: f64,
    min_stitch: f64,
    onward: impl FnMut(P) -> Option<(Polyline, TravelHow)>,
) -> Option<RetracedConnection> {
    Search::new(earlier, current, limit)?.connect(target, min_stitch, onward)
}

/// One shortest-path tree, reusable when testing different entry points on
/// the next fill. Only stitches within the available distance may be used.
pub(super) struct Search {
    graph: SewnGraph,
    dist: Vec<f64>,
    via: Vec<usize>,
    limit: f64,
}

impl Search {
    pub(super) fn new(earlier: &[Run], current: &[P], limit: f64) -> Option<Self> {
        let &start = current.last()?;
        if current.len() < 2 {
            return None;
        }
        // The first segment supplies node zero, the current needle position.
        let mut segments = vec![Segment {
            a: start,
            b: current[current.len() - 2],
        }];
        for pair in current[..current.len() - 1]
            .windows(2)
            .chain(earlier.iter().flat_map(|run| run.pts.windows(2)))
        {
            if pair[0] != pair[1]
                && pair[0].dist(start).min(pair[1].dist(start)) <= limit + pair[0].dist(pair[1])
            {
                segments.push(Segment {
                    a: pair[0],
                    b: pair[1],
                });
            }
        }
        let graph = SewnGraph::build(&segments);
        let (dist, via) = graph.shortest(0, limit);
        Some(Self {
            graph,
            dist,
            via,
            limit,
        })
    }

    pub(super) fn approach(&self, target: P) -> f64 {
        self.graph
            .points
            .iter()
            .zip(&self.dist)
            .filter_map(|(&p, &cost)| {
                let gap = p.dist(target);
                (cost + gap <= self.limit).then_some(gap + cost * 0.04)
            })
            .fold(f64::INFINITY, f64::min)
    }

    pub(super) fn connect(
        &self,
        target: P,
        min_stitch: f64,
        mut onward: impl FnMut(P) -> Option<(Polyline, TravelHow)>,
    ) -> Option<RetracedConnection> {
        let Self {
            graph,
            dist,
            via,
            limit,
        } = self;
        let limit = *limit;
        let mut exits = graph
            .points
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, &p)| (dist[i] + p.dist(target), i))
            .filter(|&(estimate, _)| estimate <= limit)
            .collect::<Vec<_>>();
        exits.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut shortest = limit;
        let mut answer = None;
        for (estimate, i) in exits.into_iter().take(36) {
            if estimate > shortest {
                break;
            }
            let Some(back) = graph.route(0, i, via, min_stitch) else {
                continue;
            };
            let portal = graph.points[i];
            let Some((path, how)) = onward(portal) else {
                continue;
            };
            let mut combined = vec![portal];
            combined.extend(path.iter().copied());
            combined.push(target);
            let cost = dist[i] + polyline_length(&combined);
            if cost <= shortest {
                shortest = cost;
                answer = Some(RetracedConnection {
                    back,
                    path,
                    how,
                    length: dist[i],
                });
            }
        }
        answer
    }
}

/// Try retracing along already-sewn runs of this color (pure same-color Run /
/// stroke retrace when `zone` is `None`, or a hidden `zone` bridge between
/// sewn reaches when `zone` is `Some`). No existing cut jump participates.
pub(super) fn mixed(
    earlier: &[Run],
    from: P,
    to: P,
    limit: f64,
    min_stitch: f64,
    zone: Option<&crate::route::Zone>,
    hop: f64,
) -> Option<(Polyline, TravelHow)> {
    let mut segments: Vec<Segment> = earlier
        .iter()
        .flat_map(|r| r.pts.windows(2))
        .filter(|pair| pair[0] != pair[1] && pair[0].dist(from).min(pair[1].dist(from)) <= limit)
        .map(|pair| Segment {
            a: pair[0],
            b: pair[1],
        })
        .collect();
    if segments.is_empty() {
        return None;
    }
    // If `to` lands on the interior of an already-sewn segment within `hop`
    // (e.g., a T-junction where branch C meets the middle of stroke B→A),
    // split that segment at the projection so the graph has a switch node there.
    let mut best_proj: Option<(f64, usize, P)> = None;
    for (idx, seg) in segments.iter().enumerate() {
        let d = seg.b - seg.a;
        let len2 = d.x * d.x + d.y * d.y;
        if len2 <= 1e-12 {
            continue;
        }
        let t = (((to.x - seg.a.x) * d.x + (to.y - seg.a.y) * d.y) / len2).clamp(0.0, 1.0);
        if t <= 1e-4 || t >= 1.0 - 1e-4 {
            continue;
        }
        let p = seg.a.lerp(seg.b, t);
        let dist = to.dist(p);
        if dist <= hop && best_proj.is_none_or(|b| dist < b.0) {
            best_proj = Some((dist, idx, p));
        }
    }
    if let Some((_, idx, p)) = best_proj {
        let seg = segments[idx];
        segments[idx] = Segment { a: seg.a, b: p };
        segments.push(Segment { a: p, b: seg.b });
    }
    let graph = SewnGraph::build(&segments);
    let nearest = |p: P| {
        graph
            .points
            .iter()
            .enumerate()
            .map(|(i, q)| (p.dist(*q), i))
            .filter(|&(d, _)| d <= hop)
            .min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let (entry, start) = nearest(from)?;
    let (left, before) = graph.shortest(start, limit);
    if let Some((exit, finish)) = nearest(to) {
        if left[finish].is_finite() {
            let path = graph.route(start, finish, &before, min_stitch)?;
            let mut combined = vec![graph.points[start]];
            combined.extend(path);
            combined.push(to);
            return (entry + left[finish] + exit <= limit)
                .then_some((combined, TravelHow::Retrace));
        }
        let zone = zone?;
        let (right, after) = graph.shortest(finish, limit);
        let shortlist = |cost: &[f64], goal: P| {
            let mut candidates: Vec<_> = cost
                .iter()
                .enumerate()
                .filter(|&(_, d)| d.is_finite())
                .map(|(i, &d)| (d + graph.points[i].dist(goal), i))
                .collect();
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            candidates.truncate(8);
            candidates
        };
        let a = shortlist(&left, to);
        let b = shortlist(&right, from);
        let mut trials: Vec<_> = a
            .iter()
            .flat_map(|&(_, i)| b.iter().map(move |&(_, j)| (i, j)))
            .map(|(i, j)| {
                (
                    entry + left[i] + graph.points[i].dist(graph.points[j]) + right[j] + exit,
                    i,
                    j,
                )
            })
            .collect();
        trials.sort_by(|a, b| a.0.total_cmp(&b.0).then((a.1, a.2).cmp(&(b.1, b.2))));
        for (estimate, i, j) in trials.into_iter().take(16) {
            if estimate > limit {
                break;
            }
            let (a, b) = (graph.points[i], graph.points[j]);
            let Some(bridge) =
                zone.route_multi(a, b, limit - entry - exit - left[i] - right[j], hop)
            else {
                continue;
            };
            let Some(head) = graph.route(start, i, &before, min_stitch) else {
                continue;
            };
            // The second shortest-path tree is rooted at the exit, so reverse
            // its route including its root, excluding the shared join node.
            let Some(tail) = graph.route(finish, j, &after, min_stitch) else {
                continue;
            };
            let mut path = vec![graph.points[start]];
            path.extend(head);
            path.extend(bridge);
            path.extend(tail.into_iter().rev().skip(1));
            if j != finish {
                path.push(graph.points[finish]);
            }
            path.push(to);
            return Some((path, TravelHow::Under));
        }
        return None;
    }
    // One-sided multi-hop bridge: `from` retraces along already-sewn runs to a
    // portal `i`, then crosses the buried cover `zone` directly into `to`.
    let zone = zone?;
    let mut candidates: Vec<_> = left
        .iter()
        .enumerate()
        .filter(|&(_, d)| d.is_finite())
        .map(|(i, &d)| (entry + d + graph.points[i].dist(to), i))
        .filter(|&(est, _)| est <= limit)
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (estimate, i) in candidates.into_iter().take(8) {
        if estimate > limit {
            break;
        }
        let budget = limit - entry - left[i];
        let Some(bridge) = zone.route_multi(graph.points[i], to, budget, hop) else {
            continue;
        };
        let Some(head) = graph.route(start, i, &before, min_stitch) else {
            continue;
        };
        let mut path = vec![graph.points[start]];
        path.extend(head);
        path.extend(bridge);
        return Some((path, TravelHow::Under));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_route_can_leave_and_rejoin_sewn_thread() {
        use crate::geom::{Bounds, FillRule};
        let p = |x| P::new(x, 0.0);
        let earlier = [
            Run {
                pts: vec![p(0.0), p(20.0)],
                trim_before: false,
            },
            Run {
                pts: vec![p(40.0), p(60.0)],
                trim_before: true,
            },
        ];
        let area = vec![vec![
            P::new(17.0, -4.0),
            P::new(43.0, -4.0),
            P::new(43.0, 4.0),
            P::new(17.0, 4.0),
        ]];
        let mut bounds = Bounds::empty();
        area.iter().flatten().for_each(|&p| bounds.add(p));
        let zone = crate::route::Zone::new(&[(&area, FillRule::EvenOdd)], bounds).unwrap();
        assert!(zone.route(p(0.0), p(60.0), 65.0).is_none());
        let (path, _) = mixed(&earlier, p(0.0), p(60.0), 65.0, 1.0, Some(&zone), 2.0).unwrap();
        assert!(path.contains(&p(20.0)) && path.contains(&p(40.0)));
        assert_eq!(path.last(), Some(&p(60.0)));
        assert!(mixed(&earlier, p(0.0), p(60.0), 59.0, 1.0, Some(&zone), 2.0).is_none());
    }

    #[test]
    fn pure_run_retrace_splits_t_junction_without_cover_zone() {
        let earlier = [Run {
            pts: vec![P::new(0.0, 0.0), P::new(60.0, 0.0)],
            trim_before: false,
        }];
        // Finished at tip (60, 0); next same-color run starts at mid-stroke T-junction (25, 0.5).
        let (path, how) = mixed(
            &earlier,
            P::new(60.0, 0.0),
            P::new(25.0, 0.5),
            100.0,
            1.0,
            None,
            5.0,
        )
        .unwrap();
        assert_eq!(how, TravelHow::Retrace);
        assert_eq!(path.last(), Some(&P::new(25.0, 0.5)));
    }

    #[test]
    fn an_intersection_is_a_switch_between_runs_without_using_a_cut_jump() {
        let start = P::new(60.0, 40.0);
        let target = P::new(30.0, 0.0);
        let earlier = [Run {
            pts: vec![target, P::new(30.0, 60.0)],
            trim_before: false,
        }];
        let current = [P::new(0.0, 40.0), start];
        let onward = |p| (p == target).then_some((Vec::new(), TravelHow::Across));
        let route = connect(&earlier, &current, target, 80.0, 1.0, onward).unwrap();
        assert_eq!(route.length, 70.0);
        assert!(route.back.contains(&P::new(30.0, 40.0)));
        assert_eq!(route.back.last(), Some(&target));
        assert!(connect(&earlier, &current, target, 69.0, 1.0, onward).is_none());
    }

    #[test]
    fn near_but_disconnected_strokes_do_not_create_a_switch() {
        let target = P::new(30.0, 0.0);
        let earlier = [Run {
            pts: vec![target, P::new(30.0, 39.0)],
            trim_before: false,
        }];
        let current = [P::new(0.0, 40.0), P::new(60.0, 40.0)];
        let onward = |p| (p == target).then_some((Vec::new(), TravelHow::Across));
        assert!(connect(&earlier, &current, target, 90.0, 1.0, onward).is_none());
    }

    #[test]
    fn an_already_doubled_collinear_edge_cannot_be_retraced_again() {
        let target = P::new(70.0, 0.0);
        let earlier = [Run {
            pts: vec![P::new(20.0, 0.0), target],
            trim_before: false,
        }];
        let current = [P::new(30.0, 0.0), P::new(0.0, 0.0)];
        let onward = |p| (p == target).then_some((Vec::new(), TravelHow::Across));
        assert!(connect(&earlier, &current, target, 80.0, 1.0, onward).is_none());
        let single = [P::new(20.0, 0.0), P::new(0.0, 0.0)];
        let found = connect(&earlier, &single, target, 80.0, 1.0, onward).unwrap();
        assert_eq!(found.length, 70.0);
        assert_eq!(found.back.last(), Some(&target));
    }
}
