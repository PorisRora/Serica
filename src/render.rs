// SPDX-License-Identifier: GPL-3.0-or-later
//! Reference rasterizer. Keep positions and barycentrics in f64 until sampling.
//! Mask inputs and blend capture data are read-only for an entire pass.
use crate::{
    mesh::Point,
    motion::decode_psb_bc3,
    plan::{edge, Compiler, Filter, Frame, Material, Mesh, Op, Pass, KERNELS},
    Error, Model, Pose, Result,
};
use std::{borrow::Cow, sync::Arc};
struct Sheet<'a> {
    data: Cow<'a, [u8]>,
    w: usize,
    h: usize,
}
impl Sheet<'_> {
    #[inline]
    fn pixel(&self, x: usize, y: usize) -> [f64; 4] {
        let k = 4 * (y * self.w + x);
        std::array::from_fn(|i| self.data[k + i] as f64)
    }
    #[inline]
    fn sample(&self, rect: [u32; 4], u: f64, v: f64, linear: bool) -> [f64; 4] {
        let [x, y, w, h] = rect.map(|v| v as usize);
        let (u, v) = (u.clamp(0., 1.) * w as f64, v.clamp(0., 1.) * h as f64);
        if !linear {
            return self.pixel(x + (u as usize).min(w - 1), y + (v as usize).min(h - 1));
        }
        let x = (x as f64 + u - 0.5).clamp(0., (self.w - 1) as f64);
        let y = (y as f64 + v - 0.5).clamp(0., (self.h - 1) as f64);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f64, y - y0 as f64);
        let (a, b, c, d) = (
            self.pixel(x0, y0),
            self.pixel(x1, y0),
            self.pixel(x0, y1),
            self.pixel(x1, y1),
        );
        std::array::from_fn(|i| {
            (a[i] * (1. - fx) + b[i] * fx) * (1. - fy) + (c[i] * (1. - fx) + d[i] * fx) * fy
        })
    }
}
fn channel(mode: u32, d: f64, s: f64, luma: f64) -> f64 {
    match mode {
        3 => d * s,
        4 => 1. - (1. - d) * (1. - s),
        256 => (d + s).min(1.),
        257 => (d + s - 1.).max(0.),
        258 | 259 => {
            if (if mode == 258 { d } else { s }) < 0.5 {
                2. * d * s
            } else {
                1. - 2. * (1. - d) * (1. - s)
            }
        }
        260 => d.powf(if s > 0.5 { 0.5 / s } else { 2. * (1. - s) }),
        261 => {
            if s < 1. {
                (d / (1. - s)).min(1.)
            } else {
                1.
            }
        }
        262 => {
            if s > 0. {
                1. - ((1. - d) / s).min(1.)
            } else {
                0.
            }
        }
        263 => d.max(s),
        264 => d.min(s),
        265 => (d - s).abs(),
        266 => d + s - 2. * d * s,
        267 => s * luma,
        _ => s,
    }
}
fn blend(dst: &mut [u8], src: [f64; 4], style: &Material, gain: [f64; 4], sa: f64) {
    if sa <= 0. {
        return;
    }
    let da = dst[3] as f64 / 255.;
    let alpha = sa + da * (1. - sa);
    let luma = if style.mode == 267 {
        (0.298912 * dst[0] as f64 + 0.586611 * dst[1] as f64 + 0.114478 * dst[2] as f64) / 255.
    } else {
        0.
    };
    let gray = 0.298912 * src[0] + 0.586611 * src[1] + 0.114478 * src[2];
    for i in 0..3 {
        let s = ((src[i] + (gray - src[i]) * style.gray) / 255. * gain[i]).min(1.);
        let d = dst[i] as f64 / 255.;
        let n = match style.mode {
            1 => d + s * sa,
            2 => d - s * sa,
            0 => (sa * ((1. - da) * s + da * s) + da * (1. - sa) * d) / alpha,
            op => (1. - sa) * d + sa * channel(op, d, s, luma),
        };
        dst[i] = (n.clamp(0., 1.) * 255.).round() as u8;
    }
    if style.mode == 0 {
        dst[3] = (alpha.clamp(0., 1.) * 255.).round() as u8;
    }
}
struct Capture {
    pixels: Vec<u8>,
    pass: Pass,
    w: usize,
    h: usize,
}
impl Capture {
    fn new(data: &[u8], stride: usize, pass: Pass) -> Self {
        let [l, t, r, b] = pass.rect.map(|v| v as usize);
        let (w, h) = (r - l, b - t);
        let mut pixels = Vec::with_capacity(w * h * 4);
        for y in t..b {
            pixels.extend_from_slice(&data[y * stride + l * 4..y * stride + r * 4]);
        }
        Self { pixels, w, h, pass }
    }
    fn sample(&self, x: f32, y: f32, smooth: bool) -> [f32; 3] {
        let at = |i, j| {
            let k = (j * self.w + i) * 4;
            [
                self.pixels[k] as f32,
                self.pixels[k + 1] as f32,
                self.pixels[k + 2] as f32,
            ]
        };
        if !smooth {
            return at(
                (x as usize).min(self.w - 1),
                self.h - 1 - ((self.h as f32 - y) as usize).min(self.h - 1),
            );
        }
        let x = (x - 0.5).clamp(0., (self.w - 1) as f32);
        let y = (y - 0.5).clamp(0., (self.h - 1) as f32);
        let (i, j) = (x as usize, y as usize);
        let (a, b) = ((i + 1).min(self.w - 1), (j + 1).min(self.h - 1));
        let (u, v) = (x - i as f32, y - j as f32);
        let (s, t, q, r) = (at(i, j), at(a, j), at(i, b), at(a, b));
        std::array::from_fn(|k| {
            (s[k] * (1. - u) + t[k] * u) * (1. - v) + (q[k] * (1. - u) + r[k] * u) * v
        })
    }
    fn over(&self, dst: &mut [u8], x: u32, y: u32, a: f64) {
        let [l, t, r, b] = self.pass.rect;
        if x < l || x >= r || y < t || y >= b || a <= 0. {
            return;
        }
        let u = (x - l) as f32 + 0.5;
        let v = (y - t) as f32 + 0.5;
        let center = self.sample(u, v, matches!(self.pass.filter, Filter::Blur { .. }));
        let result = match self.pass.filter {
            Filter::Mosaic {
                cell,
                phase,
                corner,
            } => {
                if let Some([high_u, high_v]) = corner {
                    self.sample(
                        if high_u { self.w as f32 - 0.5 } else { 0.5 },
                        if high_v { 0.5 } else { self.h as f32 - 0.5 },
                        false,
                    )
                } else {
                    let snap = |v: f32, s: f32| (v / cell).ceil() * cell + s;
                    self.sample(
                        snap(u, phase[0]),
                        self.h as f32 - snap(self.h as f32 - v, phase[1]),
                        false,
                    )
                }
            }
            Filter::Blur { index, vertical } => {
                let (_, offset, weight) = KERNELS[index];
                let mut value = center.map(|c| c * weight[0]);
                for j in 0..3 {
                    if weight[j + 1] == 0. {
                        break;
                    }
                    let (dx, dy) = if vertical {
                        (0., offset[j])
                    } else {
                        (offset[j], 0.)
                    };
                    let p = self.sample(u + dx, v - dy, true);
                    let q = self.sample(u - dx, v + dy, true);
                    for i in 0..3 {
                        value[i] += p[i] * weight[j + 1];
                        value[i] += q[i] * weight[j + 1];
                    }
                }
                value
            }
        };
        for i in 0..3 {
            dst[i] = (center[i] as f64 * (1. - a) + result[i] as f64 * a)
                .round()
                .clamp(0., 255.) as u8;
        }
    }
}
fn included(a: Point, b: Point) -> bool {
    a.y > b.y || (a.y == b.y && a.x < b.x)
}
struct Canvas<'a> {
    width: u32,
    height: u32,
    stride: usize,
    rgba: &'a mut [u8],
    masks: Vec<Vec<u8>>,
    smooth: bool,
}
impl Canvas<'_> {
    fn draw(&mut self, m: &Mesh, tex: &Sheet<'_>, mask: Option<usize>, capture: Option<&Capture>) {
        let stride = m.topology.grid.cols as usize + 1;
        for ix in m.topology.indices.as_chunks::<3>().0 {
            let (ia, mut ib, mut ic) = (ix[0] as usize, ix[1] as usize, ix[2] as usize);
            let (a, mut b, mut c) = (m.positions[ia], m.positions[ib], m.positions[ic]);
            let mut area = edge(a, b, c);
            if area == 0. {
                continue;
            }
            if area < 0. {
                std::mem::swap(&mut b, &mut c);
                std::mem::swap(&mut ib, &mut ic);
                area = -area;
            }
            let (ab, bc, ca) = (included(a, b), included(b, c), included(c, a));
            let (l, t) = (
                a.x.min(b.x).min(c.x).floor() as u32,
                a.y.min(b.y).min(c.y).floor() as u32,
            );
            let r = (a.x.max(b.x).max(c.x).ceil() as u32).min(self.width);
            let bot = (a.y.max(b.y).max(c.y).ceil() as u32).min(self.height);
            let [s, q, w] = [ia, ib, ic].map(|i| m.topology.uv[i]);
            let colors = m.material.corners.map(|_| {
                [ia, ib, ic].map(|i| {
                    m.material
                        .color(
                            (i % stride) as u32,
                            (i / stride) as u32,
                            u32::from(m.topology.grid.cols),
                            u32::from(m.topology.grid.rows),
                        )
                        .unwrap()
                })
            });
            for y in t..bot {
                for x in l..r {
                    let p = Point::new(x as f64 + 0.5, y as f64 + 0.5);
                    let wa = edge(b, c, p);
                    let wb = edge(c, a, p);
                    let wc = edge(a, b, p);
                    if wa < 0.
                        || wb < 0.
                        || wc < 0.
                        || (!ab && wc == 0.)
                        || (!bc && wa == 0.)
                        || (!ca && wb == 0.)
                    {
                        continue;
                    }
                    let u = (wa * s.x + wb * q.x + wc * w.x) / area;
                    let v = (wa * s.y + wb * q.y + wc * w.y) / area;
                    let index = y as usize * self.width as usize + x as usize;
                    let mut opacity = m.material.opacity;
                    for &id in &m.masks {
                        opacity *= self.masks[id][index] as f64 / 255.;
                    }
                    if opacity == 0. {
                        continue;
                    }
                    let gain = colors.map_or(m.material.gain, |cs| {
                        std::array::from_fn(|i| {
                            let k =
                                wa * cs[0][i] as f64 + wb * cs[1][i] as f64 + wc * cs[2][i] as f64;
                            m.material.gain[i] * (k / area * 4096.).round() / (255. * 4096.)
                        })
                    });
                    let src = tex.sample(m.tile, u, v, self.smooth);
                    let a = (src[3] / 255. * gain[3] * opacity).clamp(0., 1.);
                    if let Some(mask) = mask {
                        let b = &mut self.masks[mask][index];
                        *b = (*b as f64 + (255. - *b as f64) * a).round() as u8;
                    } else {
                        let o = y as usize * self.stride + x as usize * 4;
                        let d = &mut self.rgba[o..o + 4];
                        if let Some(b) = capture {
                            b.over(d, x, y, a)
                        } else {
                            blend(d, src, &m.material, gain, a)
                        }
                    }
                }
            }
        }
    }
}
pub fn render(frame: &Frame<'_>, rgba: &mut [u8], row_bytes: usize) -> Result<()> {
    render_pixels(frame, rgba, row_bytes, true)
}
pub(crate) fn render_pixels(
    frame: &Frame<'_>,
    rgba: &mut [u8],
    row_bytes: usize,
    clear: bool,
) -> Result<()> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 || row_bytes < w * 4 || row_bytes > rgba.len() / h {
        return Err(Error::Invalid("RGBA row length"));
    }
    let mut total = 0usize;
    let mut sheets = Vec::with_capacity(frame.atlases.len());
    for t in &frame.atlases {
        let size = t.rgba_bytes()?;
        total = total.checked_add(size).ok_or(Error::Limit("atlas size"))?;
        if total > 512 * 1024 * 1024 {
            return Err(Error::Limit("CPU atlas budget"));
        }
        let data = if t.bc3.is_empty() {
            Cow::Borrowed(t.rgba.as_slice())
        } else {
            Cow::Owned(decode_psb_bc3(t.width, t.height, &t.bc3)?)
        };
        sheets.push(Sheet {
            data,
            w: t.width as usize,
            h: t.height as usize,
        });
    }
    if clear {
        for y in 0..h {
            for px in rgba[y * row_bytes..y * row_bytes + w * 4]
                .as_chunks_mut::<4>()
                .0
            {
                px.copy_from_slice(&frame.clear)
            }
        }
    }
    let mut target = Canvas {
        width: frame.width,
        height: frame.height,
        stride: row_bytes,
        rgba,
        masks: vec![Vec::new(); frame.mask_count],
        smooth: frame.smooth,
    };
    for op in frame.ops {
        match *op {
            Op::BeginMask(id) => target.masks[id].resize(w * h, 0),
            Op::EndMask(_) => {}
            Op::Mask(id, i) => {
                let m = &frame.meshes[i];
                target.draw(m, &sheets[m.atlas], Some(id), None);
            }
            Op::Color(i) => {
                let m = &frame.meshes[i];
                if m.material.mode >= 268 {
                    for &pass in &m.effects {
                        let cap = Capture::new(target.rgba, row_bytes, pass);
                        target.draw(m, &sheets[m.atlas], None, Some(&cap));
                    }
                } else {
                    target.draw(m, &sheets[m.atlas], None, None)
                }
            }
        }
    }
    Ok(())
}
pub fn composite(model: Arc<Model>, pose: &Pose, w: u32, h: u32) -> Result<Vec<u8>> {
    let mut compiler = Compiler::new(model);
    let plan = compiler.frame(pose, w, h)?;
    let mut out = vec![0; w as usize * h as usize * 4];
    render(&plan, &mut out, w as usize * 4)?;
    Ok(out)
}
