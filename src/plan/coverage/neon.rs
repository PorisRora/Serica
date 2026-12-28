// SPDX-License-Identifier: GPL-3.0-or-later
//! One SIMD lane per triangle for the edge test and one per bound for min.
//! Coordinates are finite, validated f64 values. Only the clipped pixel
//! budget is integer. Collinear faces contribute zero independently.
use super::{Point, Vertex};
use std::arch::aarch64::*;

#[inline(always)]
pub(super) fn bounds(p: Point, limit: Point) -> [i16; 4] {
    // SAFETY: this module requires NEON; the arrays each contain two f64s.
    // Both narrowing operations are exact for pre-clipped canvas dimensions.
    unsafe {
        let xy = vld1q_f64([p.x, p.y].as_ptr());
        let hi = vld1q_f64([limit.x, limit.y].as_ptr());
        let q = vmaxq_f64(vdupq_n_f64(0.), vminq_f64(xy, hi));
        let lo = vmovn_s64(vcvtmq_s64_f64(q));
        let neg_ceil = vmovn_s64(vcvtmq_s64_f64(vnegq_f64(q)));
        let packed = vmovn_s32(vcombine_s32(lo, neg_ceil));
        let mut out = [0i16; 4];
        vst1_s16(out.as_mut_ptr(), packed);
        out
    }
}

#[inline(always)]
pub(super) fn pair(tl: Vertex, tr: Vertex, bl: Vertex, br: Vertex) -> u64 {
    // SAFETY: each bounds operand supplies four initialized i16s and the
    // coordinate arrays supply two f64s. All operations require only NEON.
    unsafe {
        let diag = vmin_s16(vld1_s16(tr.bounds.as_ptr()), vld1_s16(bl.bounds.as_ptr()));
        let outside = vcombine_s16(vld1_s16(tl.bounds.as_ptr()), vld1_s16(br.bounds.as_ptr()));
        let rects = vminq_s16(vcombine_s16(diag, diag), outside);
        // Unzip each 32-bit pair of ends, then form [-w0, -h0, -w1, -h1].
        let a = vreinterpret_s32_s16(vget_low_s16(rects));
        let b = vreinterpret_s32_s16(vget_high_s16(rects));
        let extent = vadd_s16(
            vreinterpret_s16_s32(vuzp1_s32(a, b)),
            vreinterpret_s16_s32(vuzp2_s32(a, b)),
        );
        let area = vmull_s16(extent, vrev32_s16(extent));

        // Same origins and subtraction order as edge(tl,bl,tr), edge(tr,bl,br).
        let x = vld1q_f64([tl.p.x, tr.p.x].as_ptr());
        let y = vld1q_f64([tl.p.y, tr.p.y].as_ptr());
        let dx = vsubq_f64(vdupq_n_f64(bl.p.x), x);
        let dy = vsubq_f64(vdupq_n_f64(bl.p.y), y);
        let ex = vsubq_f64(vld1q_f64([tr.p.x, br.p.x].as_ptr()), x);
        let ey = vsubq_f64(vld1q_f64([tr.p.y, br.p.y].as_ptr()), y);
        let flat = vceqzq_f64(vsubq_f64(vmulq_f64(dx, ey), vmulq_f64(dy, ex)));
        let billed = vbicq_u32(vreinterpretq_u32_s32(area), vreinterpretq_u32_u64(flat));
        // Each area fits in 27 bits and occurs twice. The sum fits in u32.
        u64::from(vaddvq_u32(billed) >> 1)
    }
}
