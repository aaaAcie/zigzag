//! Experimental shape-local coverage routing. Each precomputed fill section
//! is a required edge. Optional edges join endpoints by a usable underpath.

use super::Piece;
use crate::geom::P;

type Cost = (usize, usize, f64);
type Order = Vec<(usize, bool)>;

/// Split only at existing needle positions, separating the parts of a
/// section that intersect a proposed underpath. The shared points keep
/// every original segment in one of the resulting pieces.
pub(super) fn split_at_underpath(
    pieces: &[Piece],
    cuts: &[usize],
    witness: impl Fn(P, P) -> Option<Vec<P>>,
    min_stitch: f64,
) -> Option<(Vec<Piece>, Vec<usize>)> {
    let mut blockers = Vec::new();
    let mut out = Vec::new();
    let ways: Vec<_> = cuts
        .iter()
        .filter_map(|&at| {
            let before = pieces.get(at.checked_sub(1)?)?;
            let after = pieces.get(at)?;
            witness(*before.pts.last()?, *after.pts.first()?).map(|path| (at, path))
        })
        .collect();
    if ways.is_empty() {
        return None;
    }
    for (i, piece) in pieces.iter().enumerate() {
        let mut pts = piece.pts.clone();
        super::dedupe(&mut pts, min_stitch);
        if pts.len() < 2 {
            return None;
        }
        let blocked = |w: &[P]| {
            ways.iter()
                .any(|(cut, path)| i < *cut && super::crossings(path, &[(w[0], w[1])]) > 0)
        };
        let mut start = 0;
        let mut previous = blocked(&pts[..2]);
        for at in 1..pts.len() - 1 {
            let next = blocked(&pts[at..at + 2]);
            if previous != next {
                if previous {
                    blockers.push(out.len());
                }
                out.push(Piece::reversible(pts[start..=at].to_vec()));
                start = at;
                previous = next;
            }
        }
        if previous {
            blockers.push(out.len());
        }
        out.push(Piece::reversible(pts[start..].to_vec()));
    }
    (!blockers.is_empty() && out.len() > pieces.len()).then_some((out, blockers))
}

/// Move a run of sections beyond a cut to an earlier junction, entering
/// its far end and filling back toward the junction. Unlike reversing in
/// place, this can use coverage before the intervening rows are sewn.
pub(super) fn fill_back_from_far_end(
    mut order: Order,
    ends: impl Fn((usize, bool)) -> (P, P),
    mut replay: impl FnMut(&[(usize, bool)]) -> Vec<usize>,
) -> Order {
    let mut cuts = replay(&order);
    let n = order.len();
    for _ in 0..2 {
        let mut candidates = Vec::new();
        for &cut in cuts
            .iter()
            .filter(|&&k| (2..n.saturating_sub(1)).contains(&k))
        {
            let next_cut = cuts.iter().copied().find(|&k| k > cut).unwrap_or(n);
            for at in 1..cut {
                for end in cut + 1..=next_cut.min(n - 1) {
                    let (a, b) = (ends(order[at - 1]).1, ends(order[at]).0);
                    let (c, d) = (ends(order[cut - 1]).1, ends(order[cut]).0);
                    let (e, f) = (ends(order[end - 1]).1, ends(order[end]).0);
                    let delta =
                        a.dist(e) + d.dist(b) + c.dist(f) - a.dist(b) - c.dist(d) - e.dist(f);
                    candidates.push((delta, at, cut, end));
                }
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Try more than one earlier point along the path. Choices very
        // close to the original cut can have the same covered rows.
        let mut tested = std::collections::HashMap::new();
        let mut improved = false;
        for (_, at, cut, end) in candidates
            .into_iter()
            .filter(|&(_, at, cut, _)| {
                let count = tested.entry((cut, at / 4)).or_insert(0);
                *count += 1;
                *count <= 5
            })
            .take(40)
        {
            let mut trial = Vec::with_capacity(n);
            trial.extend_from_slice(&order[..at]);
            trial.extend(
                order[cut..end]
                    .iter()
                    .rev()
                    .map(|&(i, turned)| (i, !turned)),
            );
            trial.extend_from_slice(&order[at..cut]);
            trial.extend_from_slice(&order[end..]);
            let result = replay(&trial);
            if result.len() < cuts.len() {
                order = trial;
                cuts = result;
                improved = true;
                break;
            }
        }
        if !improved || cuts.is_empty() {
            break;
        }
    }
    order
}

fn cmp(a: Cost, b: Cost) -> std::cmp::Ordering {
    (a.0, a.1).cmp(&(b.0, b.1)).then(a.2.total_cmp(&b.2))
}

/// Try changing the first and last pieces while preserving the other
/// sections' order. Rank the endpoints cheaply, then replay the most
/// promising permutations with the real, state-dependent travel rules.
pub(super) fn choose_endpoints(
    order: Order,
    from: Option<crate::geom::P>,
    ends: impl Fn((usize, bool)) -> (crate::geom::P, crate::geom::P),
    mut exit: impl FnMut(crate::geom::P) -> (usize, f64),
    mut replay: impl FnMut(&[(usize, bool)]) -> Vec<usize>,
) -> Order {
    let entrance = |p| from.map_or(0.0, |q| q.dist(p));
    let mut starts = Vec::new();
    let mut finishes = Vec::new();
    for (i, &(piece, _)) in order.iter().enumerate() {
        for turned in [false, true] {
            let (a, b) = ends((piece, turned));
            starts.push((i, turned, entrance(a)));
            finishes.push((i, turned, exit(b)));
        }
    }
    starts.sort_by(|a, b| a.2.total_cmp(&b.2));
    finishes.sort_by(|a, b| a.2.0.cmp(&b.2.0).then(a.2.1.total_cmp(&b.2.1)));
    let score = |route: &Order,
                 replay: &mut dyn FnMut(&[(usize, bool)]) -> Vec<usize>,
                 exit: &mut dyn FnMut(crate::geom::P) -> (usize, f64)| {
        let cuts = replay(route).len();
        let (out, distance) = exit(ends(*route.last().unwrap()).1);
        (cuts + out, cuts, distance + entrance(ends(route[0]).0))
    };
    let mut best = order.clone();
    let original = score(&best, &mut replay, &mut exit);
    let mut cost = original;
    let initial = [(0, order[0].1)];
    let last = order.len() - 1;
    let final_section = [(last, order[last].1)];
    let starts = initial
        .into_iter()
        .chain(starts.iter().take(3).map(|&(i, t, _)| (i, t)));
    let finishes: Vec<_> = final_section
        .into_iter()
        .chain(finishes.iter().take(4).map(|&(i, t, _)| (i, t)))
        .collect();
    let mut seen = std::collections::HashSet::new();
    for (a, turned_in) in starts {
        for &(b, turned_out) in &finishes {
            if (a == b && (last != 0 || turned_in != turned_out))
                || !seen.insert((a, turned_in, b, turned_out))
            {
                continue;
            }
            let mut trial = vec![(order[a].0, turned_in)];
            if last != 0 {
                trial.extend(
                    order
                        .iter()
                        .enumerate()
                        .filter(|&(i, _)| i != a && i != b)
                        .map(|(_, &p)| p),
                );
                trial.push((order[b].0, turned_out));
            }
            if trial == order {
                continue;
            }
            let next = score(&trial, &mut replay, &mut exit);
            if cmp(next, cost).is_lt() {
                best = trial;
                cost = next;
            }
        }
    }
    // A distance-only prediction may displace an already viable entry in
    // the next object. Keep the route unless a trim is predicted to go.
    if cost.0 < original.0 { best } else { order }
}

/// Reconnect two cut boundaries with 2-opt. The distance sorts promising
/// pairs. Only a replay of the real planner can accept a new order.
pub(super) fn reconnect_cuts(
    mut order: Order,
    ends: impl Fn((usize, bool)) -> (crate::geom::P, crate::geom::P),
    mut replay: impl FnMut(&[(usize, bool)]) -> Vec<usize>,
) -> Order {
    let mut cuts = replay(&order);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(40);
    for _ in 0..2 {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let mut pairs = Vec::new();
        for (k, &a) in cuts.iter().enumerate().filter(|(_, a)| **a > 0) {
            for &b in &cuts[k + 1..] {
                let (p, q) = (ends(order[a - 1]).1, ends(order[a]).0);
                let (r, s) = (ends(order[b - 1]).1, ends(order[b]).0);
                let gain = p.dist(q) + r.dist(s) - p.dist(r) - q.dist(s);
                pairs.push((gain, a, b));
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut improved = false;
        for (_, a, b) in pairs.into_iter().take(8) {
            if std::time::Instant::now() >= deadline {
                break;
            }
            let mut trial = order.clone();
            trial[a..b].reverse();
            for (_, turned) in &mut trial[a..b] {
                *turned = !*turned;
            }
            let result = replay(&trial);
            if result.len() < cuts.len() {
                order = trial;
                cuts = result;
                improved = true;
                break;
            }
        }
        if !improved {
            break;
        }
    }
    order
}

/// Repair a single internal break by reversing a contiguous range of fill
/// sections. One changed seam is a trim; the other may already be sewn.
/// Replaying is necessary because reversing changes which rows are covered.
pub(super) fn repair_breaks(
    mut order: Order,
    group_entry: Option<crate::geom::P>,
    ends: impl Fn((usize, bool)) -> (crate::geom::P, crate::geom::P),
    mut replay: impl FnMut(&[(usize, bool)]) -> Vec<usize>,
) -> Order {
    let mut cuts = replay(&order);
    let is_internal = |k| k != 0 || group_entry.is_some();
    let internal = |cuts: &[usize]| cuts.iter().filter(|&&k| is_internal(k)).count();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(40);
    for _ in 0..3 {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let count = internal(&cuts);
        if count == 0 {
            break;
        }
        let n = order.len();
        let mut moves = Vec::new();
        for &k in cuts.iter().filter(|&&k| is_internal(k)) {
            for boundary in 0..=n {
                if boundary == k {
                    continue;
                }
                let (a, b) = (boundary.min(k), boundary.max(k));
                let front = order[a];
                let back = order[b - 1];
                let mut length = 0.0;
                if let Some(prev) = if a == 0 {
                    group_entry
                } else {
                    Some(ends(order[a - 1]).1)
                } {
                    length += prev.dist(ends((back.0, !back.1)).0) - prev.dist(ends(front).0);
                }
                if b < n {
                    let next = ends(order[b]).0;
                    length += ends((front.0, !front.1)).1.dist(next) - ends(back).1.dist(next);
                }
                moves.push((a, b, length));
            }
        }
        moves.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)).then(a.1.cmp(&b.1)));
        moves.dedup_by_key(|x| (x.0, x.1));
        let mut improved = false;
        for (a, b, _) in moves.into_iter().take(12) {
            if std::time::Instant::now() >= deadline {
                break;
            }
            let mut trial = order.clone();
            trial[a..b].reverse();
            for (_, turned) in &mut trial[a..b] {
                *turned = !*turned;
            }
            let next = replay(&trial);
            if internal(&next) < count && next.len() <= cuts.len() {
                order = trial;
                cuts = next;
                improved = true;
                break;
            }
        }
        if !improved {
            break;
        }
    }
    order
}

/// Insert a branch at an existing row turn before its neighbouring rows
/// are sewn. Enter at the far end along future cover and fill back to the
/// junction, then continue the host section. Keep the inserted route only
/// when both the entry and the internal transitions replay better.
pub(super) fn underpath_first(
    pieces: &mut Vec<Piece>,
    mut order: Order,
    along: P,
    reach: f64,
    mut covered: impl FnMut(P, P) -> bool,
    mut replay: impl FnMut(&[Piece], &[(usize, bool)]) -> Vec<usize>,
) -> Order {
    let mut incumbent = replay(pieces, &order);
    let remaining = incumbent.iter().filter(|&&k| k > 0).count();
    if remaining == 0 {
        return order;
    }
    // Time-budgeted convergence control (instead of an arbitrary section-count cutoff):
    // always optimize the highest-leverage cuts on any holed polygon regardless of hole count,
    // stopping gracefully once converged or when the per-shape budget (60 ms) is reached.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(60);
    for _ in 0..remaining {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let mut trials = Vec::new();
        for (i, &host) in order.iter().enumerate() {
            let line = oriented(pieces, host);
            for (j, &(branch, _)) in order.iter().enumerate().skip(i + 1) {
                if order.len() > 24 && !incumbent.iter().any(|&k| k.abs_diff(j) <= 1) {
                    continue;
                }
                for reverse in [false, true] {
                    let side = oriented(pieces, (branch, reverse));
                    let (tip, root) = (side[0], *side.last().unwrap());
                    for (at, w) in line.windows(3).enumerate() {
                        let turn = w[1];
                        let off_row = |d: P| crate::geom::cross(along, d).abs() > 0.1;
                        if off_row(w[1] - w[0]) || off_row(w[2] - w[1]) {
                            let (near, far) = (turn.dist(root), turn.dist(tip));
                            if near <= (reach * 0.25).min(15.0) && near < far && far <= reach {
                                trials.push((near * 2.0 + far, i, j, at + 1, reverse));
                            }
                        }
                    }
                }
            }
        }
        trials.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut improved = false;
        for (_, i, j, at, reverse) in trials.into_iter().take(24) {
            if std::time::Instant::now() >= deadline {
                break;
            }
            let branch = (order[j].0, reverse);
            let line = oriented(pieces, order[i]);
            if !covered(line[at], oriented(pieces, branch)[0]) {
                continue;
            }
            let parts = [
                Piece::reversible(line[..=at].to_vec()),
                Piece::reversible(line[at..].to_vec()),
            ];
            let first = pieces.len();
            pieces.extend(parts);
            let mut candidate = order.clone();
            candidate.remove(j);
            candidate.splice(i..=i, [(first, false), branch, (first + 1, false)]);
            let cuts = replay(pieces, &candidate);
            if cuts.len() < incumbent.len() && (!cuts.contains(&0) || incumbent.contains(&0)) {
                order = candidate;
                incumbent = cuts;
                improved = true;
                break;
            }
            pieces.truncate(first);
        }
        if !improved || incumbent.iter().all(|&k| k == 0) {
            break;
        }
    }
    order
}

/// Try a 2-opt seam inside a face section at an existing row turn. Splitting
/// retains the two halves and their shared needle point. Neither the fill's
/// rows nor the fabric settings need to change to expose a new connection.
pub(super) fn repair_at_row_turns(
    pieces: &mut Vec<Piece>,
    mut order: Order,
    along: P,
    reach: f64,
    mut replay: impl FnMut(&[Piece], &[(usize, bool)]) -> Vec<usize>,
) -> Order {
    let mut cuts = replay(pieces, &order);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(40);
    for _ in 0..2 {
        if std::time::Instant::now() >= deadline {
            break;
        }
        let mut candidates = Vec::new();
        for &cut in cuts.iter().filter(|&&k| k != 0) {
            let from = *oriented(pieces, order[cut - 1]).last().unwrap();
            let to = oriented(pieces, order[cut])[0];
            for (pos, &piece) in order.iter().enumerate() {
                let pts = oriented(pieces, piece);
                for (k, triple) in pts.windows(3).enumerate() {
                    let turn = triple[1];
                    let off_row = |d: P| (along.x * d.y - along.y * d.x).abs() > 0.1;
                    if !off_row(turn - triple[0]) && !off_row(triple[2] - turn) {
                        continue;
                    }
                    let cost = from.dist(turn) + turn.dist(to) - from.dist(to);
                    if from.dist(turn).max(turn.dist(to)) <= reach {
                        candidates.push((cost, cut, pos, k + 1));
                    }
                }
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        // Score the cheapest cuts independently so a single seam with many
        // similar nearby turns doesn't use up the replay budget.
        let mut attempted = std::collections::HashMap::new();
        let mut improved = false;
        for (_, cut, at, k) in candidates
            .into_iter()
            .filter(|&(_, cut, _, _)| {
                let n = attempted.entry(cut).or_insert(0);
                *n += 1;
                *n <= 16
            })
            .take(48)
        {
            if std::time::Instant::now() >= deadline {
                break;
            }
            let pts = oriented(pieces, order[at]);
            let left = Piece::reversible(pts[..=k].to_vec());
            let right = Piece::reversible(pts[k..].to_vec());
            let left_id = pieces.len();
            pieces.extend([left, right]);
            let mut trial = order.clone();
            trial.splice(at..=at, [(left_id, false), (left_id + 1, false)]);
            let split = at + 1;
            let cut = cut + usize::from(at < cut);
            let (a, b) = (split.min(cut), split.max(cut));
            trial[a..b].reverse();
            for (_, turned) in &mut trial[a..b] {
                *turned = !*turned;
            }
            let next = replay(pieces, &trial);
            if next.len() < cuts.len()
                && next.iter().filter(|&&k| k != 0).count()
                    < cuts.iter().filter(|&&k| k != 0).count()
            {
                order = trial;
                cuts = next;
                improved = true;
                break;
            }
            pieces.truncate(left_id);
        }
        if !improved {
            break;
        }
    }
    order
}

fn oriented(pieces: &[Piece], (i, turned): (usize, bool)) -> &[P] {
    let piece = &pieces[i];
    if turned {
        piece.alt.as_deref().unwrap()
    } else {
        &piece.pts
    }
}

/// Build open Euler trails without duplicating the required, dense fill
/// edges. Each section's ends start with degree one. Add cheap connections
/// between free ends, leaving two odd ends per trail. Connecting two ends
/// in the same trail is forbidden, since it would close a circuit.
///
/// This is a bounded graph heuristic. The planner still checks each
/// transition against its current sewing state and can keep the trim.
pub(super) fn open_trail_order(
    ends: &[crate::geom::P],
    first: &impl Fn(usize) -> Cost,
    step: &impl Fn(&[bool], usize, usize) -> Cost,
) -> Option<(Cost, Order)> {
    let m = ends.len();
    let sections = m / 2;
    let mut candidates = Vec::new();
    let mut seen_pairs = std::collections::HashSet::new();
    let mut only = vec![false; sections];
    for a in 0..m {
        let mut nearby: Vec<_> = (0..m).filter(|&b| a / 2 != b / 2).collect();
        nearby.sort_by(|&x, &y| ends[a].dist(ends[x]).total_cmp(&ends[a].dist(ends[y])));
        for b in nearby.into_iter().take(10) {
            if !seen_pairs.insert((a.min(b), a.max(b))) {
                continue;
            }
            // A state describes the section's entry end. Leaving endpoint
            // a means its section was entered at the other end.
            only[a / 2] = true;
            let ab = step(&only, a ^ 1, b);
            only[a / 2] = false;
            only[b / 2] = true;
            let ba = step(&only, b ^ 1, a);
            only[b / 2] = false;
            let best = if cmp(ab, ba).is_le() { ab } else { ba };
            if best.0 == 0 {
                candidates.push((a, b, best, ab.0 + ba.0));
            }
        }
    }
    candidates.sort_by(|a, b| a.3.cmp(&b.3).then(cmp(a.2, b.2)));
    let mut link = vec![None; m];
    let mut component: Vec<_> = (0..sections).collect();
    for (a, b, _, _) in candidates {
        let (from, to) = (component[a / 2], component[b / 2]);
        if link[a].is_some() || link[b].is_some() || from == to {
            continue;
        }
        link[a] = Some(b);
        link[b] = Some(a);
        for id in &mut component {
            if *id == from {
                *id = to;
            }
        }
    }

    let mut trails = Vec::<Vec<usize>>::new();
    let mut visited = vec![false; sections];
    for start in 0..m {
        if link[start].is_some() || visited[start / 2] {
            continue;
        }
        let mut trail = Vec::new();
        let mut at = start;
        loop {
            trail.push(at);
            visited[at / 2] = true;
            let Some(next) = link[at ^ 1] else { break };
            at = next;
        }
        trails.push(trail);
    }

    // Underpaths may be covered only while their target rows are unsewn.
    // Use the same state-dependent cost as the regular section planner to
    // decide which oriented trail to sew next.
    let mut order: Vec<usize> = Vec::with_capacity(sections);
    let mut done = vec![false; sections];
    let mut total: Cost = (0, 0, 0.0);
    while !trails.is_empty() {
        let score = |trail: &[usize]| {
            let mut cost: Cost = (0, 0, 0.0);
            let mut seen = done.clone();
            let mut previous = order.last().copied();
            for &next in trail {
                let s = previous.map_or_else(|| first(next), |prev| step(&seen, prev, next));
                cost = (cost.0 + s.0, cost.1 + s.1, cost.2 + s.2);
                seen[next / 2] = true;
                previous = Some(next);
            }
            cost
        };
        let best = trails
            .iter()
            .enumerate()
            .flat_map(|(i, trail)| {
                let reverse: Vec<_> = trail.iter().rev().map(|&t| t ^ 1).collect();
                [
                    (i, score(trail), trail.clone()),
                    (i, score(&reverse), reverse),
                ]
            })
            .min_by(|a, b| cmp(a.1, b.1))?;
        trails.remove(best.0);
        for t in best.2 {
            done[t / 2] = true;
            order.push(t);
        }
        total = (total.0 + best.1.0, total.1 + best.1.1, total.2 + best.1.2);
    }
    Some((
        total,
        order.into_iter().map(|t| (t / 2, t % 2 == 1)).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_is_filled_back_before_the_host_continues() {
        let host = [
            P::new(0.0, 0.0),
            P::new(10.0, 0.0),
            P::new(10.0, 3.0),
            P::new(0.0, 3.0),
        ];
        let tip = P::new(30.0, 3.0);
        let mut pieces = vec![
            Piece::reversible(host.to_vec()),
            Piece::reversible(vec![host[2], tip]),
        ];
        let result = underpath_first(
            &mut pieces,
            vec![(0, false), (1, false)],
            P::new(1.0, 0.0),
            30.0,
            |a, b| a == host[2] && b == tip,
            |_, order| if order.len() == 3 { vec![] } else { vec![1] },
        );
        assert_eq!(result, [(2, false), (1, true), (3, false)]);
        assert_eq!(pieces[2].pts, host[..3]);
        assert_eq!(pieces[3].pts, host[2..]);
    }

    #[test]
    fn underpath_blockers_can_be_split_without_changing_needle_segments() {
        let before = vec![
            P::new(-4.0, 0.0),
            P::new(-2.0, 0.0),
            P::new(2.0, 0.0),
            P::new(4.0, 0.0),
        ];
        let after = vec![P::new(-2.0, 2.0), P::new(2.0, 2.0)];
        let pieces = [Piece::fixed(before.clone()), Piece::fixed(after.clone())];
        let witness = |_, _| Some(vec![P::new(0.0, -3.0), P::new(0.0, 3.0)]);
        let (split, blockers) = split_at_underpath(&pieces, &[1], witness, 1.0).unwrap();
        assert_eq!(blockers, [1]);
        assert_eq!(split[1].pts, before[1..3]);
        assert_eq!(split.last().unwrap().pts, after);
        let needle_segments = |pieces: &[Piece]| {
            pieces
                .iter()
                .flat_map(|p| p.pts.windows(2).map(|w| (w[0], w[1])))
                .collect::<Vec<_>>()
        };
        assert_eq!(needle_segments(&split), needle_segments(&pieces));
    }

    #[test]
    fn an_early_reversed_branch_can_use_a_route_that_later_rows_block() {
        let original = vec![(0, false), (1, false), (2, false), (3, false), (4, false)];
        let wanted = vec![(0, false), (3, true), (1, false), (2, false), (4, false)];
        let ends = |(i, turned)| {
            let a = P::new(i as f64 * 7.0, 0.0);
            let b = P::new(i as f64 * 7.0, 2.0);
            if turned { (b, a) } else { (a, b) }
        };
        let replay = |route: &[(usize, bool)]| {
            let mut sewn = 0;
            let mut cuts = Vec::new();
            for (i, step) in route.windows(2).enumerate() {
                sewn |= 1 << step[0].0;
                let can_enter_branch = step == [(0, false), (3, true)] && sewn & (1 << 2) == 0;
                if !can_enter_branch
                    && ![
                        [(0, false), (1, false)],
                        [(1, false), (2, false)],
                        [(3, false), (4, false)],
                        [(3, true), (1, false)],
                        [(2, false), (4, false)],
                    ]
                    .iter()
                    .any(|seam| step == seam)
                {
                    cuts.push(i + 1);
                }
            }
            cuts
        };
        assert_eq!(replay(&original), [3]);
        assert_eq!(fill_back_from_far_end(original, ends, replay), wanted);
    }
    use crate::geom::P;

    #[test]
    fn open_trail_retains_each_fill_section_once() {
        let ends: Vec<_> = (0..16).map(|i| P::new(i as f64, 0.0)).collect();
        let (cost, order) = open_trail_order(&ends, &|t| (0, 0, t as f64), &|_, a, b| {
            let gap = ends[a ^ 1].dist(ends[b]);
            (usize::from(gap > 1.0), 0, gap)
        })
        .unwrap();
        assert_eq!(cost.0, 0);
        assert_eq!(order, (0..8).map(|i| (i, false)).collect::<Vec<_>>());
    }

    #[test]
    fn endpoint_search_can_change_both_ends_without_losing_a_section() {
        let wanted = [(2, true), (1, false), (0, true)];
        let result = choose_endpoints(
            vec![(0, false), (1, false), (2, false)],
            Some(P::new(5.0, 0.0)),
            |(i, turned)| {
                let a = P::new((2 * i) as f64, 0.0);
                let b = P::new((2 * i + 1) as f64, 0.0);
                if turned { (b, a) } else { (a, b) }
            },
            |p| (usize::from(p.x > 0.0), p.x),
            |route| if route == wanted { vec![] } else { vec![1] },
        );
        assert_eq!(result, wanted);
    }

    #[test]
    fn one_internal_trim_can_be_repaired_without_a_second_trim_boundary() {
        let target = [(0, false), (2, true), (1, true), (3, false)];
        let result = repair_breaks(
            vec![(0, false), (1, false), (2, false), (3, false)],
            None,
            |(i, turned)| {
                let a = P::new((2 * i) as f64, 0.0);
                let b = P::new((2 * i + 1) as f64, 0.0);
                if turned { (b, a) } else { (a, b) }
            },
            |route| if route == target { vec![] } else { vec![1] },
        );
        assert_eq!(result, target);
    }

    #[test]
    fn a_trim_at_group_entry_is_internal_only_after_the_fill_has_started() {
        let a = P::new(0.0, 0.0);
        let b = P::new(30.0, 0.0);
        let ends = |(_, turned)| if turned { (b, a) } else { (a, b) };
        let replay = |order: &[(usize, bool)]| if order[0].1 { vec![] } else { vec![0] };
        let plain = vec![(0, false)];
        assert_eq!(repair_breaks(plain.clone(), None, ends, replay), plain);
        assert_eq!(repair_breaks(plain, Some(b), ends, replay), [(0, true)]);
    }

    #[test]
    fn a_row_turn_split_keeps_every_original_fill_edge() {
        let a = P::new(0.0, 0.0);
        let b = P::new(4.0, 0.0);
        let c = P::new(4.0, 2.0);
        let d = P::new(0.0, 2.0);
        let e = P::new(5.0, 0.0);
        let f = P::new(8.0, 0.0);
        let mut pieces = vec![
            Piece::reversible(vec![a, b, c, d]),
            Piece::reversible(vec![e, f]),
        ];
        let order = repair_at_row_turns(
            &mut pieces,
            vec![(0, false), (1, false)],
            P::new(1.0, 0.0),
            20.0,
            |pieces, order| {
                if order.len() == 3 && oriented(pieces, order[0]) == [a, b] {
                    vec![]
                } else {
                    vec![1]
                }
            },
        );
        let sewn: Vec<_> = order.iter().map(|&id| oriented(&pieces, id)).collect();
        assert_eq!(sewn, [&[a, b][..], &[d, c, b], &[e, f]]);
    }
}
