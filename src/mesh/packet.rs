// SPDX-License-Identifier: GPL-3.0-or-later
//! A packet never spans two sprites. Each lane follows one vertex, including
//! through nonlinear ancestors. Products and additions round separately.
use super::{ActiveWarp, Error, Mapping, Net, Point, Result, Weights, LANES};
use std::ops::{Add, Div, Mul, Sub};

#[derive(Clone, Copy, Default)]
struct Pair([f64; 2]);

// The packed operations are local to this module. Neither a borrowed model nor
// the layout or alignment of the output vertex buffer is exposed to SIMD.
macro_rules! operation {
    ($trait:ident, $method:ident, $op:tt, $neon:ident) => {
        impl $trait for Pair {
            type Output = Self;
            #[inline(always)]
            fn $method(self, other: Self) -> Self {
                #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
                {
                    use std::arch::aarch64::{float64x2_t, $neon};
                    // SAFETY: both types consist of exactly two f64 lanes.
                    // NEON is a compile-time target feature on this branch.
                    unsafe {
                        let a = std::mem::transmute::<[f64; 2], float64x2_t>(self.0);
                        let b = std::mem::transmute::<[f64; 2], float64x2_t>(other.0);
                        Self(std::mem::transmute::<float64x2_t, [f64; 2]>($neon(a, b)))
                    }
                }
                #[cfg(not(all(target_arch = "aarch64", target_feature = "neon")))]
                Self([self.0[0] $op other.0[0], self.0[1] $op other.0[1]])
            }
        }
    };
}
operation!(Add, add, +, vaddq_f64);
operation!(Sub, sub, -, vsubq_f64);
operation!(Mul, mul, *, vmulq_f64);
operation!(Div, div, /, vdivq_f64);

#[inline(always)]
fn both(t: f64) -> Pair {
    Pair([t; 2])
}

#[inline(always)]
fn cubic(t: Pair) -> [Pair; 4] {
    let s = both(1.) - t;
    let k = both(3.) * s;
    [s * s * s, k * s * t, k * t * t, t * t * t]
}

#[derive(Clone, Copy, Default)]
struct Vertices {
    x: Pair,
    y: Pair,
}
impl Vertices {
    #[inline(always)]
    fn add(&mut self, c: Point, w: Pair) {
        self.x = self.x + w * both(c.x);
        self.y = self.y + w * both(c.y);
    }

    // Stream the tensor product. A changing outer patch used to materialize
    // 16 more weights for each vertex, then load them back exactly once.
    #[inline]
    fn warp(self, link: &ActiveWarp<'_>) -> Self {
        let m = link.rest;
        let b = link.bounds;
        let dx = self.x - both(m.x);
        let dy = self.y - both(m.y);
        let x = (both(m.d) * dx - both(m.c) * dy) / both(link.det);
        let y = (both(m.a) * dy - both(m.b) * dx) / both(link.det);
        let u = cubic((x + both(b.ox)) / both(b.w));
        let v = cubic((y + both(b.oy)) / both(b.h));
        let mut out = Self::default();
        for (row, y) in link.net.as_chunks::<4>().0.iter().zip(v) {
            for (&c, x) in row.iter().zip(u) {
                out.add(c, y * x);
            }
        }
        out
    }

    #[inline(always)]
    fn project(mut self, map: &Mapping<'_>) -> Self {
        if map.stop.is_some() {
            self.x = self.x + both(map.offset.x);
            self.y = self.y + both(map.offset.y);
        }
        let v = map.view;
        Self {
            x: both(v.x) + both(v.a) * self.x + both(v.c) * self.y,
            y: both(v.y) + both(v.b) * self.x + both(v.d) * self.y,
        }
    }

    #[inline(always)]
    fn valid(self) -> bool {
        let ok = |n: f64| n.abs() <= f64::from(f32::MAX);
        ok(self.x.0[0]) & ok(self.y.0[0]) & ok(self.x.0[1]) & ok(self.y.0[1])
    }
    #[inline(always)]
    fn point(self, i: usize) -> Point {
        Point::new(self.x.0[i], self.y.0[i])
    }
}

#[inline(always)]
fn sample(w: &Weights, net: &Net) -> [Vertices; 2] {
    let mut a = Vertices::default();
    let mut b = a;
    for (&[l, r, s, t], &c) in w.iter().zip(net) {
        a.add(c, Pair([l, r]));
        b.add(c, Pair([s, t]));
    }
    [a, b]
}

#[cfg(test)]
pub(super) fn unprojected(w: &Weights, net: &Net) -> [Point; LANES] {
    let [a, b] = sample(w, net);
    [a.point(0), a.point(1), b.point(0), b.point(1)]
}

#[inline(always)]
fn project<const NESTED: bool>(
    w: &Weights,
    net: &Net,
    tail: &[ActiveWarp<'_>],
    map: &Mapping<'_>,
    out: &mut [Point; LANES],
) -> bool {
    let [mut a, mut b] = sample(w, net);
    if NESTED {
        for link in tail {
            a = a.warp(link);
            b = b.warp(link);
        }
    }
    let a = a.project(map);
    let b = b.project(map);
    *out = [a.point(0), a.point(1), b.point(0), b.point(1)];
    a.valid() & b.valid()
}

#[inline]
pub(super) fn run(
    blocks: &[Weights],
    net: &Net,
    tail: &[ActiveWarp<'_>],
    map: &Mapping<'_>,
    dst: &mut [Point],
) -> Result<()> {
    debug_assert_eq!(blocks.len(), dst.len().div_ceil(LANES));
    let (chunks, last) = dst.as_chunks_mut::<LANES>();
    let mut valid = true;
    if tail.is_empty() {
        for (w, out) in blocks.iter().zip(chunks.iter_mut()) {
            valid &= project::<false>(w, net, tail, map, out);
        }
    } else {
        for (w, out) in blocks.iter().zip(chunks.iter_mut()) {
            valid &= project::<true>(w, net, tail, map, out);
        }
    }
    if !valid {
        return Err(Error::Invalid("non-finite projected vertex"));
    }
    // Padded lanes have no coordinates. Never validate them, even if the
    // unused part of a control net were to cause an overflow there.
    if !last.is_empty() {
        let [a, b] = sample(&blocks[chunks.len()], net);
        for (p, mut q) in last.iter_mut().zip([a.point(0), a.point(1), b.point(0)]) {
            for link in tail {
                q = link.apply(q);
            }
            *p = map.project(q)?;
        }
    }
    Ok(())
}
