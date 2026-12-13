use super::DigitizedImage;

/// Find a continuous longitudinal ridge near the middle of the silhouette.
/// A ridge can be light or dark. The silhouette supplies a prior, and the
/// source image supplies local contrast. This is a candidate for review.
pub(super) fn propose(image: &DigitizedImage, rgba: &[u8]) -> Option<Vec<[f64; 2]>> {
    let (w, h) = image.size();
    let [mut min_x, mut min_y, mut max_x, mut max_y] = [w, h, 0, 0];
    for y in 0..h {
        for x in 0..w {
            if image.region_at(x, y).is_some() {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    let horizontal = max_x.saturating_sub(min_x) > max_y.saturating_sub(min_y);
    let (a_min, a_max, c_min, c_max) = if horizontal {
        (min_x, max_x, min_y, max_y)
    } else {
        (min_y, max_y, min_x, max_x)
    };
    let length = a_max.checked_sub(a_min)?;
    let breadth = c_max.checked_sub(c_min)?;
    if length < 20 || breadth < 6 {
        return None;
    }
    let xy = |along, cross| {
        if horizontal {
            (along, cross)
        } else {
            (cross, along)
        }
    };
    let inside = |along, cross| {
        let (x, y) = xy(along, cross);
        image.region_at(x, y).is_some()
    };
    let brightness = |along, cross| {
        let (x, y) = xy(along, cross);
        let p = &rgba[(y * w + x) * 4..];
        0.21 * f64::from(p[0]) + 0.72 * f64::from(p[1]) + 0.07 * f64::from(p[2])
    };
    let blur = (breadth / 180).max(1);
    let tone = |along: usize, cross: usize| {
        let mut count = 0.0;
        let mut total = 0.0;
        for a in along.saturating_sub(blur)..=(along + blur).min(a_max) {
            for c in cross.saturating_sub(blur)..=(cross + blur).min(c_max) {
                if inside(a, c) {
                    total += brightness(a, c);
                    count += 1.0;
                }
            }
        }
        if count > 0.0 {
            total / count
        } else {
            brightness(along, cross)
        }
    };
    let offset = (breadth / 58).max(2);
    let contrast = |along, cross: usize| {
        let mid = tone(along, cross);
        let mut strongest: f64 = 0.0;
        for (distance, weight) in [(offset, 1.0), (2 * offset, 0.72), (3 * offset, 0.52)] {
            if cross < c_min + distance
                || cross + distance > c_max
                || !inside(along, cross - distance)
                || !inside(along, cross + distance)
            {
                continue;
            }
            let left = mid - tone(along, cross - distance);
            let right = mid - tone(along, cross + distance);
            if left * right > 0.0 {
                strongest = strongest.max(weight * left.abs().min(right.abs()));
            }
        }
        strongest
    };

    let step = (length / 110).max(1);
    let rows: Vec<_> = (a_min + length * 15 / 100..=a_min + length * 98 / 100)
        .step_by(step)
        .collect();
    let n = breadth + 1;
    let center = (c_min + c_max) as f64 * 0.5;
    let mut previous = vec![0.0; n];
    let mut predecessors = Vec::with_capacity(rows.len());
    for (row, &along) in rows.iter().enumerate() {
        let first = (c_min..=c_max).find(|&c| inside(along, c))?;
        let last = (first..=c_max).rev().find(|&c| inside(along, c))?;
        let cross_center = (first + last) as f64 * 0.5;
        let taper = (((along - a_min) as f64 / length as f64 - 0.75) / 0.25).clamp(0.0, 1.0);
        let width_scale = (breadth as f64 * 0.055).max(2.0);
        let target = center + (cross_center - center) * (0.2 + 0.8 * taper);
        let mut scores = vec![f64::NEG_INFINITY; n];
        let mut back = vec![0; n];
        for cross in first..=last {
            if !inside(along, cross) {
                continue;
            }
            let i = cross - c_min;
            let reach = step + 1;
            let (prev, score) = if row == 0 {
                (i, 0.0)
            } else {
                (i.saturating_sub(reach)..=(i + reach).min(n - 1))
                    .map(|j| {
                        (
                            j,
                            previous[j] - 25.0 * ((i as f64 - j as f64) / step as f64).powi(2),
                        )
                    })
                    .max_by(|a, b| a.1.total_cmp(&b.1))?
            };
            let centrality = ((cross as f64 - target) / width_scale).powi(2);
            scores[i] = score + 0.45 * contrast(along, cross).min(55.0) - 6.0 * centrality;
            back[i] = prev;
        }
        previous = scores;
        predecessors.push(back);
    }
    let mut i = (0..n).max_by(|&a, &b| previous[a].total_cmp(&previous[b]))?;
    if !previous[i].is_finite() {
        return None;
    }
    let mut path = Vec::new();
    let mut evidence = 0.0;
    let gap = (rows.len() / 18).max(1);
    for row in (0..rows.len()).rev() {
        let along = rows[row];
        let cross = c_min + i;
        evidence += contrast(along, cross);
        if row % gap == 0 || row + 1 == rows.len() {
            let (x, y) = xy(along, cross);
            path.push([x as f64 + 0.5, y as f64 + 0.5]);
        }
        i = predecessors[row][i];
    }
    path.reverse();
    (evidence >= 3.0 * rows.len() as f64 && path.len() >= 2).then_some(path)
}
