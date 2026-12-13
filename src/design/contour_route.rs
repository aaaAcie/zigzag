//! Order offset rings by local inward links. A parent can service several
//! children from their own junctions before completing the parent ring.
use crate::geom::{P, Polyline};
use std::collections::HashMap;

pub(super) fn join(
    levels: Vec<Vec<Polyline>>,
    reach: f64,
    min_stitch: f64,
    inside: impl Fn(P, P) -> bool,
) -> Vec<Polyline> {
    if reach <= 0.0 {
        return levels.into_iter().flatten().collect();
    }
    let mut rows: Vec<_> = levels
        .into_iter()
        .enumerate()
        .flat_map(|(depth, rows)| rows.into_iter().map(move |row| (depth, row)))
        .filter(|(_, row)| row.len() >= 4)
        .collect();
    for (_, row) in &mut rows {
        if row
            .first()
            .zip(row.last())
            .is_some_and(|(a, b)| a.dist(*b) < 1e-7)
        {
            row.pop();
        }
    }

    type Port = (usize, usize);
    let mut grid = HashMap::<(i64, i64), Vec<Port>>::new();
    let mut children = vec![Vec::<(usize, Port)>::new(); rows.len()];
    let mut roots = Vec::new();
    for (i, (depth, row)) in rows.iter().enumerate() {
        let cell = |p: P| ((p.x / reach).floor() as i64, (p.y / reach).floor() as i64);
        let mut best: Option<((usize, f64), Port, usize)> = None;
        for (at, &p) in row.iter().enumerate() {
            let (x, y) = cell(p);
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for &(j, k) in grid.get(&(x + dx, y + dy)).into_iter().flatten() {
                        // Prefer the immediate outer ring. At a pinched
                        // fork another child or a two-level link can still
                        // be reachable without crossing the fabric.
                        let tier = match depth - rows[j].0 {
                            1 => 0,
                            2 => 1,
                            0 => 2,
                            _ => continue,
                        };
                        let q = rows[j].1[k];
                        let gap = p.dist(q);
                        if (gap >= min_stitch || gap < 1e-7)
                            && gap <= reach
                            && best.is_none_or(|prior| (tier, gap) < prior.0)
                            && inside(p, q)
                        {
                            best = Some(((tier, gap), (j, k), at));
                        }
                    }
                }
            }
        }
        match best {
            Some((_, (j, k), at)) => children[j].push((k, (i, at))),
            None => roots.push(i),
        }
        for (at, &p) in row.iter().enumerate() {
            grid.entry(cell(p)).or_default().push((i, at));
        }
    }
    for links in &mut children {
        links.sort_unstable();
    }

    enum Step {
        Enter(Port),
        Sew(P),
    }
    roots
        .into_iter()
        .map(|root| {
            let mut sewn = Vec::new();
            let mut stack = vec![Step::Enter((root, 0))];
            while let Some(step) = stack.pop() {
                match step {
                    Step::Sew(p) => {
                        if sewn.last() != Some(&p) {
                            sewn.push(p);
                        }
                    }
                    Step::Enter((i, at)) => {
                        let row = &rows[i].1;
                        stack.push(Step::Sew(row[at]));
                        for k in (0..row.len()).rev() {
                            let j = (at + k) % row.len();
                            let p = row[j];
                            let first = children[i].partition_point(|link| link.0 < j);
                            let after = children[i].partition_point(|link| link.0 <= j);
                            for &(_, child) in children[i][first..after].iter().rev() {
                                stack.push(Step::Sew(p));
                                stack.push(Step::Enter(child));
                            }
                            stack.push(Step::Sew(p));
                        }
                    }
                }
            }
            sewn
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_descends_into_both_children_and_keeps_every_row_edge() {
        let ring = |x, y, w, h| {
            vec![
                P::new(x, y),
                P::new(x + w, y),
                P::new(x + w, y + h),
                P::new(x, y + h),
                P::new(x, y),
            ]
        };
        let levels = vec![
            vec![ring(0.0, 0.0, 14.0, 8.0)],
            vec![ring(1.0, 1.0, 4.0, 3.0), ring(9.0, 1.0, 4.0, 3.0)],
        ];
        let walks = join(levels.clone(), 2.0, 0.5, |_, _| true);
        assert_eq!(walks.len(), 1);
        for row in levels.iter().flatten() {
            for edge in row.windows(2) {
                assert!(walks[0].windows(2).any(|w| w == edge));
            }
        }
        assert_eq!(walks[0].first(), walks[0].last());
        assert_eq!(join(levels, 2.0, 0.5, |_, _| false).len(), 3);
    }
}
