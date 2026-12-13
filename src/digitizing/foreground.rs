use std::collections::VecDeque;

/// Extend the opaque backdrop mask along faint, narrow gaps where softer
/// pixels separate two stronger foreground edges. The gap must touch the
/// existing exterior, and the weak evidence can only extend it a short way.
pub(super) fn extend_into_slits(
    width: usize,
    height: usize,
    rgba: &[u8],
    backdrop: [u8; 3],
    background: &mut [bool],
) {
    let probe = (width.min(height) as f64 * 0.009).round().max(2.0) as usize;
    if width <= 2 * probe || height <= 2 * probe {
        return;
    }
    let limit = (width.min(height) as f64 * 0.06).round().max(3.0) as usize;
    let distance: Vec<_> = rgba
        .chunks_exact(4)
        .map(|p| (super::rgb_dist([p[0], p[1], p[2]], backdrop) as f32).sqrt())
        .collect();
    let rgb = |idx: usize| -> [f32; 3] {
        [
            rgba[idx * 4] as f32,
            rgba[idx * 4 + 1] as f32,
            rgba[idx * 4 + 2] as f32,
        ]
    };
    let bg_rgb = [backdrop[0] as f32, backdrop[1] as f32, backdrop[2] as f32];
    let rel_chroma = |c: [f32; 3]| -> f32 {
        let d0 = c[0] - bg_rgb[0];
        let d1 = c[1] - bg_rgb[1];
        let d2 = c[2] - bg_rgb[2];
        d0.max(d1).max(d2) - d0.min(d1).min(d2)
    };
    // A genuine antialiased background slit pixel between two flanking edges
    // A and C is a convex mixture P = (1 - a) * B + a * E of backdrop B and
    // edge average E = (A + C) / 2. It must lie near segment [B, E] in RGB
    // space and cannot gain chroma relative to B beyond its flanking edges.
    // This prevents saturated foreground highlights (such as pale-green leaf
    // variegation next to a dark outline) from being misclassified as slits.
    let is_backdrop_mix = |idx: usize, d: usize| -> bool {
        if distance[idx - d].min(distance[idx + d]) <= distance[idx] + 43.0 {
            return false;
        }
        let p = rgb(idx);
        let a = rgb(idx - d);
        let c = rgb(idx + d);
        if rel_chroma(p) > rel_chroma(a).max(rel_chroma(c)) + 12.0 {
            return false;
        }
        let e = [
            (a[0] + c[0]) * 0.5,
            (a[1] + c[1]) * 0.5,
            (a[2] + c[2]) * 0.5,
        ];
        let v = [e[0] - bg_rgb[0], e[1] - bg_rgb[1], e[2] - bg_rgb[2]];
        let u = [p[0] - bg_rgb[0], p[1] - bg_rgb[1], p[2] - bg_rgb[2]];
        let vv = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
        if vv <= 1e-6 {
            return false;
        }
        let t = ((u[0] * v[0] + u[1] * v[1] + u[2] * v[2]) / vv).clamp(0.0, 1.0);
        let r0 = u[0] - t * v[0];
        let r1 = u[1] - t * v[1];
        let r2 = u[2] - t * v[2];
        (r0 * r0 + r1 * r1 + r2 * r2).sqrt() <= 14.0
    };
    let mut candidate = vec![false; background.len()];
    for y in probe..height - probe {
        for x in probe..width - probe {
            let i = y * width + x;
            // Only near-backdrop pixels (within ~32% of full RGB span) can be
            // antialiased background inside a narrow slit; darker pixels are
            // solid foreground features or stitch creases.
            if background[i] || distance[i] > 140.0 {
                continue;
            }
            candidate[i] = [
                probe,
                probe * width,
                probe * (width - 1),
                probe * (width + 1),
            ]
            .into_iter()
            .any(|d| is_backdrop_mix(i, d));
        }
    }

    // Grow candidate slit pixels into a temporary mask first so we can discard
    // shallow 1–2 px antialiasing fringes along concave notch walls: a genuine
    // slit must extend at least 3 pixels deep (narrow channel or bridged gap).
    let mut visited = background.to_vec();
    let mut added = Vec::new();
    let mut depth_of = vec![0usize; background.len()];
    let mut queue = VecDeque::new();
    for y in probe..height - probe {
        for x in probe..width - probe {
            let i = y * width + x;
            if background[i]
                && [i - 1, i + 1, i - width, i + width]
                    .iter()
                    .any(|&j| candidate[j])
            {
                queue.push_back((x, y, 0));
            }
        }
    }
    while let Some((x, y, depth)) = queue.pop_front() {
        if depth >= limit {
            continue;
        }
        for ny in y - 1..=y + 1 {
            for nx in x - 1..=x + 1 {
                let j = ny * width + nx;
                if visited[j] || !candidate[j] {
                    continue;
                }
                if x != nx && y != ny {
                    let a = y * width + nx;
                    let b = ny * width + x;
                    if !visited[a] && !visited[b] {
                        // Give diagonally touching pixels a shared edge so the
                        // hole stays connected after vectorization.
                        let bridge = if distance[a] <= distance[b] { a } else { b };
                        if distance[bridge] > 180.0 {
                            continue;
                        }
                        visited[bridge] = true;
                        depth_of[bridge] = depth + 1;
                        added.push(bridge);
                    }
                }
                visited[j] = true;
                depth_of[j] = depth + 1;
                added.push(j);
                queue.push_back((nx, ny, depth + 1));
            }
        }
    }

    // Commit only connected slit components that actually penetrate at least
    // 3 pixels deep; shallow 1–2 px wall nicks would otherwise be amplified by
    // inward border offsetting into visible dents on satin outlines.
    let mut in_added = vec![false; background.len()];
    for &idx in &added {
        in_added[idx] = true;
    }
    let mut seen = vec![false; background.len()];
    for &start in &added {
        if seen[start] {
            continue;
        }
        let mut comp = Vec::new();
        let mut max_depth = 0;
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(u) = stack.pop() {
            comp.push(u);
            max_depth = max_depth.max(depth_of[u]);
            let ux = u % width;
            let uy = u / width;
            for ny in uy.saturating_sub(1)..=(uy + 1).min(height - 1) {
                for nx in ux.saturating_sub(1)..=(ux + 1).min(width - 1) {
                    let v = ny * width + nx;
                    if in_added[v] && !seen[v] {
                        seen[v] = true;
                        stack.push(v);
                    }
                }
            }
        }
        if max_depth >= 3 {
            for idx in comp {
                background[idx] = true;
            }
        }
    }
}
