//! Centerlines of satin columns which will be sewn later.
use super::{FillRule, P, Polyline, Shape, Zone, segment_inside};
use crate::geom::{polyline_length, resample_keep_corners};
use crate::stitch::satin;

pub(super) struct Corridor {
    points: Polyline,
    rails: Vec<(P, P)>,
    closed: bool,
    half_width: f64,
}

impl Corridor {
    fn from_rails(rails: &satin::Rails) -> Vec<Self> {
        let mut corridors = Vec::new();
        let cover = rails.outline();
        let raw_pairs = satin::pairs(rails, 4.0);
        let half_width = if raw_pairs.is_empty() {
            10.0
        } else {
            let sum: f64 = raw_pairs.iter().map(|(a, b)| a.dist(*b) * 0.5).sum();
            (sum / raw_pairs.len() as f64).clamp(4.0, 45.0)
        };
        let mut points: Polyline = Vec::with_capacity(raw_pairs.len());
        let mut rail_pairs: Vec<(P, P)> = Vec::with_capacity(raw_pairs.len());
        for (a, b) in raw_pairs {
            let mid = a.lerp(b, 0.5);
            if points.last().is_some_and(|p| p.dist(mid) < 1e-7) {
                continue;
            }
            points.push(mid);
            rail_pairs.push((a, b));
        }
        if rails.closed
            && points
                .first()
                .zip(points.last())
                .is_some_and(|(a, b)| a.dist(*b) < 1e-7)
        {
            points.pop();
            rail_pairs.pop();
        }
        if points.len() < 2 {
            return corridors;
        }
        let safe = |a, b| segment_inside(&cover, FillRule::EvenOdd, a, b, 0.5);
        let count = points.len();
        if rails.closed {
            let gap = (0..count).find(|&i| !safe(points[i], points[(i + 1) % count]));
            if let Some(i) = gap {
                let shift = (i + 1) % count;
                points.rotate_left(shift);
                rail_pairs.rotate_left(shift);
            } else {
                corridors.push(Self {
                    points,
                    rails: rail_pairs,
                    closed: true,
                    half_width,
                });
                return corridors;
            }
        }
        // A bad bend truncates a corridor rather than discarding the
        // usable lengths elsewhere on the column.
        let mut start = 0;
        for cut in (1..count)
            .filter(|&i| !safe(points[i - 1], points[i]))
            .chain([count])
        {
            if cut - start >= 2 {
                corridors.push(Self {
                    points: points[start..cut].to_vec(),
                    rails: rail_pairs[start..cut].to_vec(),
                    closed: false,
                    half_width,
                });
            }
            start = cut;
        }
        corridors
    }

    pub(super) fn for_shape(shape: &Shape) -> Vec<Self> {
        let mut corridors = Vec::new();
        for rails in super::satin_rails(shape).into_iter().flatten() {
            corridors.extend(Self::from_rails(&rails));
        }
        corridors
    }

    pub(super) fn for_columns(shape: &Shape, columns: &[usize]) -> Vec<Self> {
        let mut corridors = Vec::new();
        for (idx, rails) in super::satin_rails(shape).into_iter().enumerate() {
            if columns.contains(&idx)
                && let Ok(rails) = rails
            {
                corridors.extend(Self::from_rails(&rails));
            }
        }
        corridors
    }

    /// Invisible satin-mimicking return along an already-sewn same-color satin
    /// column (e.g. satin B→A, then a sparse zigzag return A→B aligned with the
    /// satin's own rail-to-rail stitch grain to reach C without trimming,
    /// without a visible lengthwise streak, and without heavy double-satin bulk).
    pub(super) fn route_spine(
        &self,
        zone: Option<&Zone>,
        from: P,
        to: P,
        limit: f64,
        hop: f64,
    ) -> Option<Polyline> {
        // An endpoint on a satin rail lies ~half_width away from the centerline.
        let attach = self.half_width + hop;
        let nearest_port = |p: P| -> Option<(f64, usize)> {
            self.points
                .iter()
                .enumerate()
                .map(|(i, &q)| (p.dist(q), i))
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
                .filter(|&(d, _)| d <= attach + 1e-6)
        };
        let (d_a, a) = nearest_port(from)?;
        let n = self.points.len();
        let exit_candidates: Vec<(f64, usize)> = if let Some(hit) = nearest_port(to) {
            vec![hit]
        } else if zone.is_some() {
            let mut near: Vec<_> = self
                .points
                .iter()
                .enumerate()
                .map(|(i, &q)| (to.dist(q), i))
                .filter(|&(d, _)| d < limit)
                .collect();
            near.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
            near.truncate(4);
            near
        } else {
            return None;
        };
        let mut best: Option<(f64, Polyline)> = None;
        for &(_, b) in &exit_candidates {
            if a == b {
                continue;
            }
            for forward in [false, true] {
                if !self.closed && (a < b) != forward {
                    continue;
                }
                let mut indices = vec![a];
                let mut i = a;
                while i != b {
                    i = if forward {
                        (i + 1) % n
                    } else {
                        (i + n - 1) % n
                    };
                    indices.push(i);
                }
                let center: Polyline = indices.iter().map(|&idx| self.points[idx]).collect();
                let spine_len = polyline_length(&center);
                let budget = best.as_ref().map_or(limit, |r| r.0);
                if d_a + spine_len > budget {
                    continue;
                }
                let end_pt = center[center.len() - 1];
                let tail = if end_pt.dist(to) <= attach.min(budget - d_a - spine_len) {
                    vec![to]
                } else if let Some(z) = zone {
                    let Some(t) = z.route_from(end_pt, to, budget - d_a - spine_len, hop) else {
                        continue;
                    };
                    t
                } else {
                    continue;
                };
                let tail_target = tail[0];
                let tail_len = end_pt.dist(tail_target) + polyline_length(&tail);
                let mut way = if self.rails.len() == self.points.len() && indices.len() >= 2 {
                    self.sparse_satin_return(&indices, from, tail_target)
                } else {
                    resample_keep_corners(&center, 25.0)
                };
                way.extend(tail);
                let cost = d_a + spine_len + tail_len;
                if cost <= budget {
                    best = Some((cost, way));
                }
            }
        }
        best.map(|(_, path)| path)
    }

    /// Sparse rail-to-rail zigzag mimicking the satin's own stitch direction
    /// (inset slightly so needle points stay neatly inside the satin edge).
    /// Adaptive half-step keeps stitch slant <= ~16° to blend invisibly into
    /// the satin grain while adding only ~25–35% density (zero pile-up bulk).
    fn sparse_satin_return(&self, indices: &[usize], from: P, tail_target: P) -> Polyline {
        let inset = |(l, r): (P, P)| -> (P, P) { (l.lerp(r, 0.06), r.lerp(l, 0.06)) };
        let mut cum = Vec::with_capacity(indices.len());
        cum.push(0.0);
        for w in indices.windows(2) {
            let d = self.points[w[0]].dist(self.points[w[1]]);
            cum.push(*cum.last().unwrap() + d);
        }
        let total_len = *cum.last().unwrap();
        if total_len <= 1e-6 {
            return vec![self.points[indices[0]]];
        }
        let sample = |s: f64| -> (P, P) {
            let pos = cum.partition_point(|&c| c < s);
            if pos == 0 {
                return inset(self.rails[indices[0]]);
            }
            if pos >= cum.len() {
                return inset(self.rails[*indices.last().unwrap()]);
            }
            let c0 = cum[pos - 1];
            let c1 = cum[pos];
            let t = if c1 > c0 + 1e-9 {
                ((s - c0) / (c1 - c0)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (l0, r0) = inset(self.rails[indices[pos - 1]]);
            let (l1, r1) = inset(self.rails[indices[pos]]);
            (l0.lerp(l1, t), r0.lerp(r1, t))
        };

        // Start by swinging across to the opposite rail from where `from` sits,
        // continuing the satin's natural left↔right rhythm immediately.
        let (l0, r0) = sample(0.0);
        let first_is_right = from.dist(l0) <= from.dist(r0);
        let (l_end, r_end) = sample(total_len);
        let want_end_right = tail_target.dist(r_end) <= tail_target.dist(l_end);

        // Adaptive advance per cross-stitch: ~28% of column width (clamped to
        // 0.5–0.9 mm) keeps slant near the satin grain (~10–16°) with low bulk.
        let half_step = (2.0 * self.half_width * 0.28).clamp(5.0, 9.0);
        let mut n_steps = (total_len / half_step).round().max(1.0) as usize;
        // Adjust parity by +1 when needed so the final stitch lands directly on
        // the rail closest to `tail_target` (avoiding a lengthwise stub).
        let end_is_right = (n_steps % 2 == 1) == first_is_right;
        if end_is_right != want_end_right {
            n_steps += 1;
        }

        let mut pts = Vec::with_capacity(n_steps);
        let mut side_right = first_is_right;
        for k in 1..=n_steps {
            let s = total_len * (k as f64 / n_steps as f64);
            let (l, r) = sample(s);
            pts.push(if side_right { r } else { l });
            side_right = !side_right;
        }
        pts
    }

    pub(super) fn route(
        &self,
        zone: &Zone,
        from: P,
        to: P,
        limit: f64,
        hop: f64,
    ) -> Option<Polyline> {
        let ports = |p: P| {
            let mut nearest: Vec<_> = self
                .points
                .iter()
                .enumerate()
                .filter_map(|(i, &q)| {
                    if !self.closed && (i == 0 || i + 1 == self.points.len()) {
                        return None;
                    }
                    Some((p.dist(q), i))
                })
                .filter(|&(gap, _)| gap < limit)
                .collect();
            nearest.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            nearest.truncate(3);
            nearest
        };
        let entry = ports(from);
        let exit = ports(to);
        let n = self.points.len();
        let reach = |a: P, b: P, budget: f64| {
            if a.dist(b) <= hop.min(budget) {
                Some(vec![b])
            } else {
                zone.route(a, b, budget)
            }
        };
        let mut best: Option<(f64, Polyline)> = None;
        for &(near_a, a) in &entry {
            for &(near_b, b) in &exit {
                if a == b {
                    continue;
                }
                for forward in [false, true] {
                    if !self.closed && (a < b) != forward {
                        continue;
                    }
                    let mut center = vec![self.points[a]];
                    let mut i = a;
                    while i != b {
                        i = if forward {
                            (i + 1) % n
                        } else {
                            (i + n - 1) % n
                        };
                        center.push(self.points[i]);
                    }
                    let length = polyline_length(&center);
                    let budget = best.as_ref().map_or(limit, |r| r.0);
                    if near_a + length + near_b > budget {
                        continue;
                    }
                    let Some(mut head) = reach(from, center[0], budget - length - near_b) else {
                        continue;
                    };
                    let entry_len = from.dist(head[0]) + polyline_length(&head);
                    let Some(tail) =
                        reach(center[center.len() - 1], to, budget - length - entry_len)
                    else {
                        continue;
                    };
                    head.extend(resample_keep_corners(&center, 30.0).into_iter().skip(1));
                    head.extend(tail);
                    let total = from.dist(head[0]) + polyline_length(&head);
                    if total <= budget {
                        best = Some((total, head));
                    }
                }
            }
        }
        best.map(|(_, path)| path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Bounds;

    #[test]
    fn a_centerline_carries_a_route_and_respects_both_attachment_limits() {
        let rings = vec![vec![
            P::new(0.0, 0.0),
            P::new(80.0, 0.0),
            P::new(80.0, 8.0),
            P::new(0.0, 8.0),
        ]];
        let mut bounds = Bounds::empty();
        rings.iter().flatten().for_each(|&p| bounds.add(p));
        let zone = Zone::new(&[(&rings, FillRule::EvenOdd)], bounds).unwrap();
        let corridor = Corridor {
            points: (0..=20).map(|i| P::new(f64::from(i) * 4.0, 4.0)).collect(),
            rails: Vec::new(),
            closed: false,
            half_width: 4.0,
        };
        let a = P::new(4.0, 4.0);
        let b = P::new(76.0, 4.0);
        assert_eq!(
            corridor.route(&zone, a, b, 80.0, 2.5).unwrap().last(),
            Some(&b)
        );
        assert!(corridor.route(&zone, a, b, 71.0, 2.5).is_none());
        assert!(
            corridor
                .route(&zone, a, P::new(76.0, 28.0), 110.0, 2.5)
                .is_none()
        );
    }

    #[test]
    fn satin_return_mimics_rail_to_rail_satin_grain() {
        // Horizontal satin column x=0..120 (12 mm long), width 24 (2.4 mm, y=0..24).
        let points: Polyline = (0..=30).map(|i| P::new(f64::from(i) * 4.0, 12.0)).collect();
        let rails: Vec<(P, P)> = (0..=30)
            .map(|i| (P::new(f64::from(i) * 4.0, 0.0), P::new(f64::from(i) * 4.0, 24.0)))
            .collect();
        let corridor = Corridor {
            points,
            rails,
            closed: false,
            half_width: 12.0,
        };
        let from = P::new(120.0, 0.0); // ended on top rail at A
        let to = P::new(0.0, 24.0); // next branch C starts on bottom rail at B
        let path = corridor.route_spine(None, from, to, 200.0, 5.0).unwrap();
        assert_eq!(path.last(), Some(&to));
        // Every interior zigzag stitch crosses almost across the full satin width
        // (left↔right), NOT lengthwise along the centerline y=12!
        let interior = &path[..path.len() - 1];
        assert!(interior.len() >= 10, "should emit sparse satin cross-stitches");
        assert!(
            interior.iter().all(|p| (p.y - 12.0).abs() >= 9.0),
            "every return needle point should sit near a rail, not on the centerline"
        );
        for w in interior.windows(2) {
            let dx = (w[1].x - w[0].x).abs();
            let dy = (w[1].y - w[0].y).abs();
            assert!(
                dy > dx * 2.5,
                "each return stitch should align closely with satin rungs (dx={dx:.1}, dy={dy:.1})"
            );
        }
    }
}
