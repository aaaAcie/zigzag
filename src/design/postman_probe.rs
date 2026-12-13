use super::{
    Bounds, FEW_ROWS, FillRule, P, Piece, PlanOptions, Polyline, Zone, crossings, dedupe,
    route_along, segment_inside, straight_runs,
};
use serde_json::json;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const SOLVER: &str = include_str!("../../tools/postman_solver.py");

struct SolverWindow<'a> {
    shared: Option<&'a AtomicU64>,
    started: Instant,
    limit: Duration,
}

impl<'a> SolverWindow<'a> {
    fn reserve(shared: Option<&'a AtomicU64>) -> Option<Self> {
        let amount = if let Some(pool) = shared {
            let mut left = pool.load(Relaxed);
            loop {
                if left < 350 {
                    return None;
                }
                let reserved = left.min(4_000);
                match pool.compare_exchange_weak(left, left - reserved, Relaxed, Relaxed) {
                    Ok(_) => break reserved,
                    Err(current) => left = current,
                }
            }
        } else {
            4_000
        };
        Some(Self {
            shared,
            started: Instant::now(),
            limit: Duration::from_millis(amount),
        })
    }

    fn left(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }
}

impl Drop for SolverWindow<'_> {
    fn drop(&mut self) {
        if let Some(shared) = self.shared {
            shared.fetch_add(self.left().as_millis() as u64, Relaxed);
        }
    }
}

pub(super) fn solve(
    pieces: &[Piece],
    order: Vec<(usize, bool)>,
    area: &(Vec<Polyline>, FillRule),
    raw_area: &(Vec<Polyline>, FillRule),
    ring: &[Polyline],
    opt: &PlanOptions,
    python: Option<&Path>,
    shape_id: &str,
    blocker_sections: &[usize],
    endpoints: (Option<P>, Option<P>),
    replay: &mut impl FnMut(&[Piece], &[(usize, bool)]) -> Vec<usize>,
) -> Vec<(usize, bool)> {
    let command = || {
        if let Some(python) = python {
            let mut command = Command::new(python);
            command.args(["-c", SOLVER]);
            return Some(command);
        }
        let mut command = Command::new(std::env::var_os("ZIGZAG_POSTMAN_PYTHON")?);
        command.arg(std::env::var_os("ZIGZAG_POSTMAN_SCRIPT")?);
        Some(command)
    };
    let shared = opt.postman_budget_ms.as_deref();
    if shared.is_some_and(|s| s.load(Relaxed) < 350) || !(2..=96).contains(&order.len()) {
        return order;
    }
    let cuts = replay(pieces, &order);
    let internal = cuts.iter().filter(|&&k| k > 0).count();
    if internal < 2 {
        return order;
    }
    let Some(window) = SolverWindow::reserve(shared) else {
        return order;
    };
    let indices: Vec<_> = order.iter().map(|&(i, _)| i).collect();
    let hint: Vec<_> = order
        .iter()
        .enumerate()
        .map(|(i, &(_, rev))| 2 * i + rev as usize)
        .collect();
    let rows: Vec<_> = indices
        .iter()
        .map(|&i| straight_runs(&pieces[i].pts))
        .collect();
    let mut ports = Vec::new();
    for &i in &indices {
        for raw in [&pieces[i].pts, pieces[i].alt.as_ref().unwrap()] {
            let mut pts = raw.clone();
            dedupe(&mut pts, opt.min_stitch);
            ports.push((pts[0], *pts.last().unwrap()));
        }
    }
    let mut bounds = Bounds::empty();
    for p in raw_area.0.iter().flatten() {
        bounds.add(*p);
    }
    let zone = Zone::new(&[(&raw_area.0, raw_area.1)], bounds);
    let m = ports.len();
    let endpoint_costs: Vec<_> = ports
        .iter()
        .map(|&(a, b)| {
            [
                endpoints.0.map_or(0, |p| (a.dist(p) * 10.0).round() as u64),
                endpoints.1.map_or(0, |p| (b.dist(p) * 10.0).round() as u64),
            ]
        })
        .collect();
    let mut pairs = std::collections::BTreeSet::new();
    for i in 0..m {
        let mut outgoing: Vec<_> = (0..m).filter(|&j| i / 2 != j / 2).collect();
        outgoing.sort_by(|&a, &b| {
            ports[i]
                .1
                .dist(ports[a].0)
                .total_cmp(&ports[i].1.dist(ports[b].0))
        });
        pairs.extend(outgoing.iter().take(14).map(|&j| (i, j)));
        outgoing.sort_by(|&a, &b| {
            ports[a]
                .1
                .dist(ports[i].0)
                .total_cmp(&ports[b].1.dist(ports[i].0))
        });
        pairs.extend(outgoing.iter().take(14).map(|&j| (j, i)));
    }
    pairs.extend(hint.windows(2).map(|w| (w[0], w[1])));
    let mut arcs = Vec::new();
    let mut blockers = std::collections::HashMap::<(usize, usize), Vec<usize>>::new();
    for (i, j) in pairs {
        if window.left() < Duration::from_millis(350) {
            return order;
        }
        let (a, b): (P, P) = (ports[i].1, ports[j].0);
        let gap = a.dist(b);
        let incumbent = i / 2 + 1 == j / 2 && hint[i / 2] == i && hint[j / 2] == j;
        let mut add = |path: &[P], cut: bool| {
            let over: Vec<_> = if gap <= opt.max_jump_no_trim || cut {
                Vec::new()
            } else {
                rows.iter()
                    .enumerate()
                    .filter_map(|(k, row)| {
                        let n = crossings(path, row);
                        (n > 0 && k != j / 2).then_some((k, n))
                    })
                    .collect()
            };
            if over.iter().any(|&(k, n)| k == i / 2 && n > FEW_ROWS) {
                return;
            }
            if !cut && !over.is_empty() {
                blockers
                    .entry((i, j))
                    .or_default()
                    .extend(over.iter().map(|(k, _)| *k));
            }
            arcs.push(json!([
                i,
                j,
                cut as usize,
                (crate::geom::polyline_length(path) * 10.0).round() as u64,
                over
            ]));
        };
        if gap <= opt.max_jump_no_trim {
            add(&[a, b], false);
        } else if gap <= opt.travel_route {
            if gap <= opt.travel_inside && segment_inside(&area.0, area.1, a, b, 2.0) {
                add(&[a, b], false);
            }
            if let Some(mut path) = route_along(ring, a, b, opt.travel_route) {
                path.insert(0, a);
                add(&path, false);
            }
            if let Some(mut path) = zone
                .as_ref()
                .and_then(|z| z.route_from(a, b, opt.travel_route, opt.max_jump_no_trim))
            {
                path.insert(0, a);
                add(&path, false);
            }
        }
        if incumbent {
            // The existing route can exploit coverage from later objects or
            // the row-avoiding search. Its connections have been replayed.
            add(&[a, b], cuts.contains(&(j / 2)));
            if !cuts.contains(&(j / 2)) && gap > opt.max_jump_no_trim {
                // With no known static path, preserve the incumbent as a
                // permissive arc. The candidate still needs actual replay.
                arcs.push(json!([i, j, 0, (gap * 10.0).round() as u64, []]));
            }
        } else {
            add(&[a, b], true);
        }
    }
    let mut excluded = Vec::<Vec<usize>>::new();
    let mut failures = Vec::new();
    let mut conflicts = Vec::new();
    eprintln!(
        "postman {shape_id}: comparing {} face sections",
        order.len()
    );
    for attempt in 0..2 {
        let remaining = window.left();
        if remaining < Duration::from_millis(350) {
            break;
        }
        let seconds = remaining.as_secs_f64() * if attempt == 0 { 0.48 } else { 0.85 };
        let input = json!({"n":order.len(),"arcs":&arcs,"hint":&hint,"limit":FEW_ROWS,
            "cut_limit":internal-1,
            "excluded":&excluded,"failures":&failures,"blockers":&blocker_sections,
            "ports":&endpoint_costs,"attempt":attempt,"seconds":seconds,
            "conflicts":if attempt == 0 { &[][..] } else { &conflicts[..] }});
        let Some(mut command) = command() else { break };
        let Ok(mut child) = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() else {
            break;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(input.to_string().as_bytes());
        }
        while !matches!(child.try_wait(), Ok(Some(_))) {
            if window.left().is_zero() {
                let _ = child.kill();
                let _ = child.wait();
                return order;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let Ok(output) = child.wait_with_output() else {
            break;
        };
        if !output.status.success() {
            eprintln!("postman {shape_id}: solver exited with {}", output.status);
            break;
        }
        let Ok(candidate) = serde_json::from_slice::<Vec<usize>>(&output.stdout) else {
            break;
        };
        if candidate.is_empty() && order.len() > 30 {
            continue;
        }
        if candidate.len() != order.len() || candidate.iter().any(|&k| k >= m) {
            break;
        }
        let mut seen = vec![false; order.len()];
        if candidate
            .iter()
            .any(|&k| std::mem::replace(&mut seen[k / 2], true))
        {
            break;
        }
        let trial: Vec<_> = candidate
            .iter()
            .map(|&k| (indices[k / 2], k % 2 != 0))
            .collect();
        let actual = replay(pieces, &trial);
        let adds_entry_trim = actual.contains(&0) && !cuts.contains(&0);
        let worse_exit = endpoints.1.is_some_and(|p| {
            let last = ports[*candidate.last().unwrap()].1;
            let previous = ports[*hint.last().unwrap()].1;
            previous.dist(p) <= opt.max_jump_no_trim && last.dist(p) > opt.max_jump_no_trim
        });
        eprintln!("postman {shape_id}: actual cut positions {actual:?}; incumbent {cuts:?}");
        if !adds_entry_trim
            && !worse_exit
            && actual.len() < cuts.len()
            && actual.iter().filter(|&&k| k != 0).count() < cuts.iter().filter(|&&k| k != 0).count()
        {
            return trial;
        }
        for &k in actual.iter().filter(|&&k| k > 0) {
            let (lead, next) = (candidate[k - 1], candidate[k]);
            failures.push(json!([lead, next, &candidate[..k]]));
            let Some(related) = blockers.get(&(lead, next)) else {
                continue;
            };
            let mut subset: Vec<_> = candidate[..k - 1]
                .iter()
                .filter(|&&id| related.contains(&(id / 2)))
                .copied()
                .collect();
            if subset.is_empty() || subset.len() > 8 || window.left() < Duration::from_millis(450) {
                continue;
            }
            let mut still_blocks = |ids: &[usize]| {
                let reduced: Vec<_> = ids
                    .iter()
                    .copied()
                    .chain([lead, next])
                    .map(|id| (indices[id / 2], id % 2 != 0))
                    .collect();
                replay(pieces, &reduced).contains(&(reduced.len() - 1))
            };
            if !still_blocks(&subset) {
                continue;
            }
            let mut at = 0;
            while at < subset.len() && window.left() >= Duration::from_millis(450) {
                let mut smaller = subset.clone();
                smaller.remove(at);
                if still_blocks(&smaller) {
                    subset = smaller;
                } else {
                    at += 1;
                }
            }
            // This is a replay-backed search hint, not a claim that every
            // possible physical path between the endpoints is blocked.
            conflicts.push(json!([lead, next, subset]));
        }
        excluded.push(candidate);
    }
    order
}
