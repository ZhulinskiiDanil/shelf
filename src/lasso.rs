//! Free-form and polygon selections: pure geometry for the lasso and for editing the
//! outline point by point. Coordinates are screen pixels as f32.

use crate::geom::Rect;

pub type Pt = (f32, f32);

/// Douglas–Peucker simplification of an open polyline (the lasso is closed later).
pub fn simplify(pts: &[Pt], eps: f32) -> Vec<Pt> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut keep = vec![false; pts.len()];
    keep[0] = true;
    keep[pts.len() - 1] = true;
    let mut stack = vec![(0usize, pts.len() - 1)];
    while let Some((a, b)) = stack.pop() {
        let (mut far, mut dmax) = (0, 0.0f32);
        for i in a + 1..b {
            let d = seg_dist(pts[i], pts[a], pts[b]);
            if d > dmax {
                (far, dmax) = (i, d);
            }
        }
        if dmax > eps {
            keep[far] = true;
            stack.push((a, far));
            stack.push((far, b));
        }
    }
    pts.iter().zip(keep).filter(|(_, k)| *k).map(|(p, _)| *p).collect()
}

/// Distance from `p` to the segment `a`–`b`.
pub fn seg_dist(p: Pt, a: Pt, b: Pt) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) };
    let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - qx).powi(2) + (p.1 - qy).powi(2)).sqrt()
}

/// Even-odd point-in-polygon test.
pub fn contains(poly: &[Pt], p: Pt) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + n - 1) % n]);
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
    }
    inside
}

/// Pixel bounds of the polygon (right/bottom exclusive).
pub fn bounds(poly: &[Pt]) -> Rect {
    let (mut l, mut t, mut r, mut b) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in poly {
        l = l.min(p.0);
        t = t.min(p.1);
        r = r.max(p.0);
        b = b.max(p.1);
    }
    if poly.is_empty() {
        return Rect::default();
    }
    Rect::new(l.floor() as i32, t.floor() as i32, r.ceil() as i32, b.ceil() as i32)
}

/// Makes everything outside the polygon transparent white (BGRA 255,255,255,0) and the
/// inside opaque. `origin` = screen position of pixel (0, 0). Scanline fill: for each row
/// the crossings are sorted and the spans between pairs are inside.
pub fn mask(bgra: &mut [u8], w: usize, h: usize, origin: (i32, i32), poly: &[Pt]) {
    let n = poly.len();
    let mut xs: Vec<f32> = Vec::new();
    for y in 0..h {
        let cy = origin.1 as f32 + y as f32 + 0.5;
        xs.clear();
        for i in 0..n {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            if (a.1 > cy) != (b.1 > cy) {
                xs.push(a.0 + (cy - a.1) * (b.0 - a.0) / (b.1 - a.1));
            }
        }
        xs.sort_by(|a, b| a.total_cmp(b));
        let row = &mut bgra[y * w * 4..(y + 1) * w * 4];
        let mut x = 0usize;
        let mut spans = xs.chunks_exact(2);
        loop {
            // Pixel centre cx is inside when x0 <= cx < x1.
            let (start, end) = match spans.next() {
                Some(s) => (col(s[0], origin.0, w), col(s[1], origin.0, w)),
                None => (w, w),
            };
            for px in row[x * 4..start.max(x) * 4].chunks_exact_mut(4) {
                px.copy_from_slice(&[255, 255, 255, 0]);
            }
            for px in row[start.max(x) * 4..end.max(start).max(x) * 4].chunks_exact_mut(4) {
                px[3] = 255;
            }
            x = end.max(start).max(x);
            if start >= w {
                break;
            }
        }
    }
}

/// First column whose centre is at or right of screen x `sx`.
fn col(sx: f32, ox: i32, w: usize) -> usize {
    ((sx - ox as f32 - 0.5).ceil().max(0.0) as usize).min(w)
}

/// What a press on an editable outline grabs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Hit {
    Vertex(usize),
    /// Midpoint of edge `i`→`i+1`: dragging it inserts a vertex.
    Mid(usize),
    Inside,
}

pub fn hit(poly: &[Pt], p: Pt, tol: f32) -> Option<Hit> {
    let d = |a: Pt| ((a.0 - p.0).powi(2) + (a.1 - p.1).powi(2)).sqrt();
    if let Some((i, _)) = poly.iter().enumerate().map(|(i, &v)| (i, d(v))).filter(|(_, x)| *x <= tol).min_by(|a, b| a.1.total_cmp(&b.1)) {
        return Some(Hit::Vertex(i));
    }
    for (i, m) in midpoints(poly, tol * 3.0) {
        if d(m) <= tol {
            return Some(Hit::Mid(i));
        }
    }
    contains(poly, p).then_some(Hit::Inside)
}

/// Midpoints of edges long enough to show an "add point" handle.
pub fn midpoints(poly: &[Pt], min_len: f32) -> Vec<(usize, Pt)> {
    let n = poly.len();
    (0..n)
        .filter_map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
            (len >= min_len).then_some((i, ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)))
        })
        .collect()
}

pub fn rect_poly(r: &Rect) -> Vec<Pt> {
    let (l, t, rr, b) = (r.l as f32, r.t as f32, r.r as f32, r.b as f32);
    vec![(l, t), (rr, t), (rr, b), (l, b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplify_keeps_corners() {
        // An L made of many collinear points collapses to its 3 corners.
        let mut pts: Vec<Pt> = (0..=20).map(|i| (i as f32, 0.0)).collect();
        pts.extend((1..=20).map(|i| (20.0, i as f32)));
        assert_eq!(simplify(&pts, 0.5), vec![(0.0, 0.0), (20.0, 0.0), (20.0, 20.0)]);
        // Small wiggles along a straight run are removed.
        let wig: Vec<Pt> = (0..=10).map(|i| (i as f32 * 10.0, (i % 2) as f32 * 0.3)).collect();
        assert_eq!(simplify(&wig, 1.0), vec![(0.0, 0.0), (100.0, 0.0)]);
    }

    #[test]
    fn inside_and_bounds() {
        let tri = vec![(0.0, 0.0), (10.0, 0.0), (0.0, 10.0)];
        assert!(contains(&tri, (2.0, 2.0)));
        assert!(!contains(&tri, (8.0, 8.0)));
        assert_eq!(bounds(&tri), Rect::new(0, 0, 10, 10));
        assert_eq!(bounds(&[(1.5, 2.2), (3.1, 4.9)]), Rect::new(1, 2, 4, 5));
    }

    #[test]
    fn mask_matches_point_test() {
        // Concave "C" shape: the mask must agree with contains() at every pixel centre.
        let poly = vec![(0.0, 0.0), (12.0, 0.0), (12.0, 4.0), (4.0, 4.0), (4.0, 8.0), (12.0, 8.0), (12.0, 12.0), (0.0, 12.0)];
        let (w, h, o) = (14usize, 14usize, (-1, -1));
        let mut px = vec![10u8; w * h * 4];
        mask(&mut px, w, h, o, &poly);
        for y in 0..h {
            for x in 0..w {
                let c = (o.0 as f32 + x as f32 + 0.5, o.1 as f32 + y as f32 + 0.5);
                let p = &px[(y * w + x) * 4..(y * w + x) * 4 + 4];
                if contains(&poly, c) {
                    assert_eq!(p, &[10, 10, 10, 255], "inside {x},{y}");
                } else {
                    assert_eq!(p, &[255, 255, 255, 0], "outside {x},{y}");
                }
            }
        }
    }

    #[test]
    fn grabbing_points() {
        let sq = rect_poly(&Rect::new(0, 0, 100, 100));
        assert_eq!(hit(&sq, (101.0, 2.0), 6.0), Some(Hit::Vertex(1)));
        assert_eq!(hit(&sq, (50.0, 103.0), 6.0), Some(Hit::Mid(2)));
        assert_eq!(hit(&sq, (50.0, 40.0), 6.0), Some(Hit::Inside));
        assert_eq!(hit(&sq, (150.0, 40.0), 6.0), None);
        // Short edges get no midpoint handle.
        assert!(midpoints(&[(0.0, 0.0), (5.0, 0.0), (5.0, 5.0)], 18.0).is_empty());
    }
}
