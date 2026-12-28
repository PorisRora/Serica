// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact budget for the two triangles sharing a cell diagonal. Rounding is
//! local to this counter and is never fed back into the vertex positions.
use super::{Point, MAX_CANVAS};

const _: () = assert!(MAX_CANVAS < (1 << 15));

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon;
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use neon as lanes;
#[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
use scalar as lanes;

#[cfg(any(test, not(all(target_arch = "aarch64", target_feature = "neon"))))]
mod scalar {
    use super::*;
    use crate::plan::edge;

    // Lanes are left, top, -right, -bottom. Their minima form the union.
    #[inline(always)]
    pub(super) fn bounds(p: Point, limit: Point) -> [i16; 4] {
        let x = p.x.clamp(0., limit.x);
        let y = p.y.clamp(0., limit.y);
        [x as i16, y as i16, -x.ceil() as i16, -y.ceil() as i16]
    }

    #[inline(always)]
    fn union(a: [i16; 4], b: [i16; 4]) -> [i16; 4] {
        std::array::from_fn(|i| a[i].min(b[i]))
    }

    #[inline(always)]
    pub(super) fn pair(tl: Vertex, tr: Vertex, bl: Vertex, br: Vertex) -> u64 {
        let diagonal = union(bl.bounds, tr.bounds);
        let bill = |p: Vertex| {
            let [l, t, nr, nb] = union(diagonal, p.bounds);
            // Both differences are in [-8192, 0].
            let w = i32::from(l) + i32::from(nr);
            let h = i32::from(t) + i32::from(nb);
            (w * h) as u64
        };
        let a = edge(tl.p, bl.p, tr.p) != 0.;
        let b = edge(tr.p, bl.p, br.p) != 0.;
        u64::from(a) * bill(tl) + u64::from(b) * bill(br)
    }
}

#[derive(Clone, Copy, Default)]
struct Vertex {
    p: Point,
    bounds: [i16; 4],
}

pub(super) fn coverage(points: &[Point], cols: usize, w: u32, h: u32) -> u64 {
    debug_assert!(w <= MAX_CANVAS && h <= MAX_CANVAS && (1..=64).contains(&cols));
    let stride = cols + 1;
    debug_assert_eq!(points.len() % stride, 0);
    let limit = Point::new(f64::from(w), f64::from(h));
    let vertex = |p| Vertex {
        p,
        bounds: lanes::bounds(p, limit),
    };
    let mut above = [Vertex::default(); 65];
    let mut rows = points.chunks_exact(stride);
    let Some(first) = rows.next() else { return 0 };
    let above = &mut above[..stride];
    for (slot, &p) in above.iter_mut().zip(first) {
        *slot = vertex(p);
    }
    // The rolling row holds the original coordinate and its clipped interval.
    // Read each output vertex once, retire both incident faces together.
    let mut work = 0u64;
    for row in rows {
        let mut bl = vertex(row[0]);
        let mut tl = std::mem::replace(&mut above[0], bl);
        for (slot, &p) in above[1..].iter_mut().zip(&row[1..]) {
            let br = vertex(p);
            let tr = std::mem::replace(slot, br);
            // Even 64*64 folded cells covering the maximum canvas use 40 bits.
            work = work.wrapping_add(lanes::pair(tl, tr, bl, br));
            tl = tr;
            bl = br;
        }
    }
    work
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{edge, COVER_LIMIT};

    fn reference(points: &[Point], cols: usize, w: u32, h: u32) -> u64 {
        let stride = cols + 1;
        let mut sum = 0;
        for row in 0..points.len() / stride - 1 {
            for x in 0..cols {
                let i = row * stride + x;
                for [a, b, c] in [[i, i + stride, i + 1], [i + 1, i + stride, i + stride + 1]] {
                    let (a, b, c) = (points[a], points[b], points[c]);
                    if edge(a, b, c) == 0. {
                        continue;
                    }
                    let length = |a: f64, b: f64, c: f64, limit: u32| {
                        let lo = a.min(b).min(c).floor().clamp(0., limit.into());
                        let hi = a.max(b).max(c).ceil().clamp(0., limit.into());
                        (hi - lo) as u64
                    };
                    sum += length(a.x, b.x, c.x, w) * length(a.y, b.y, c.y, h);
                }
            }
        }
        sum
    }

    #[test]
    fn cell_lanes_match_reference_at_rounding_boundaries() {
        let high = f64::from(f32::MAX);
        let tiny = f64::from_bits(1);
        let after = f64::from_bits(1f64.to_bits() + 1);
        let before = f64::from_bits(1f64.to_bits() - 1);
        let coords = [
            -high, -0., tiny, before, 1., after, 99.25, 127.9, 8191.1, high,
        ];
        let limit = Point::new(100., 8192.);
        for &x in &coords {
            for &y in &coords {
                for &z in &coords {
                    let q = [
                        Point::new(x, y),
                        Point::new(z, x),
                        Point::new(y, z),
                        Point::new(x, z),
                    ];
                    let [tl, tr, bl, br] = q.map(|p| {
                        let bounds = lanes::bounds(p, limit);
                        assert_eq!(bounds, scalar::bounds(p, limit));
                        Vertex { p, bounds }
                    });
                    let want = reference(&q, 1, 100, 8192);
                    assert_eq!(lanes::pair(tl, tr, bl, br), want);
                    assert_eq!(scalar::pair(tl, tr, bl, br), want);
                }
            }
        }
    }
    #[test]
    fn clipping_degeneracy_and_pixel_limit() {
        let p = Point::new;
        let m = f64::from(MAX_CANVAS);
        let a = p(-1., -0.0);
        let b = p(m, 0.);
        let c = p(0., m);
        let d = p(m + 0.5, m);
        for quad in [[a, b, c, d], [b, a, d, c], [d, c, b, a]] {
            assert_eq!(coverage(&quad, 1, MAX_CANVAS, MAX_CANVAS), COVER_LIMIT);
        }
        let folded = [a, b, a, c, d, c];
        assert_eq!(
            coverage(&folded, 2, MAX_CANVAS, MAX_CANVAS),
            2 * COVER_LIMIT
        );
        let line = [p(-0., 0.), p(1., 1.), p(2., 2.), p(4., 4.)];
        assert_eq!(coverage(&line, 1, 1, 1), 0);
        let t = 12.0f64.to_bits();
        let thin = [
            p(f64::from_bits(t - 1), 0.),
            p(f64::from_bits(t + 1), 0.),
            p(f64::from_bits(t - 1), m),
            p(f64::from_bits(t + 1), m),
        ];
        assert_eq!(coverage(&thin, 1, 24, 7), 28);
    }

    #[test]
    fn packed_grid_matches_independent_triangle_bounds() {
        let mut state = 7748u64;
        let mut next = || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) as u32
        };
        for i in 0..512 {
            let cols = i % 64 + 1;
            let rows = if i == 63 {
                64
            } else {
                1 + next() as usize % 24
            };
            let w = 1 + next() % MAX_CANVAS;
            let h = 1 + next() % MAX_CANVAS;
            let mut coord = |limit: u32| {
                let bits = next();
                match bits % 16 {
                    0 => -0.,
                    1 => f64::from(limit),
                    2 => 1.0e20,
                    3 => -1.0e20,
                    4 => f64::from_bits(1),
                    _ => (f64::from(bits) / f64::from(u32::MAX) * 1.5 - 0.25) * f64::from(limit),
                }
            };
            let pts: Vec<_> = (0..(cols + 1) * (rows + 1))
                .map(|_| Point::new(coord(w), coord(h)))
                .collect();
            assert_eq!(
                coverage(&pts, cols, w, h),
                reference(&pts, cols, w, h),
                "grid {i}"
            );
        }
    }
}
