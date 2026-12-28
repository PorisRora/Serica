// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    mesh::{Affine, Bounds, Net, Point},
    Error, Model, Result, Value,
};
use serica_motion::{CurveCache, FrameSelection};

pub(crate) fn num(x: Option<&Value>, default: f64) -> Result<f64> {
    x.map_or(Ok(default), |v| v.number_or(default))
}
fn flag(x: Option<&Value>) -> Result<bool> {
    x.map_or(Ok(false), |v| v.flag_or(false))
}
pub(crate) fn mask(value: &Value, field: &str, default: u32) -> u32 {
    if let Value::Int(i) = value.field(field) {
        *i as u32
    } else {
        default
    }
}
#[derive(Clone, Copy)]
struct Fields<'a> {
    value: &'a Value,
    mask: u32,
}
impl<'a> Fields<'a> {
    fn new(value: &'a Value) -> Self {
        Self {
            value,
            mask: mask(value, "mask", u32::MAX),
        }
    }
    fn get(&self, bit: u32, key: &str) -> Option<&'a Value> {
        if self.mask & bit != 0 {
            self.value.get(key)
        } else {
            None
        }
    }
    fn read(&self, bit: u32, key: &str, default: f64) -> Result<f64> {
        num(self.get(bit, key), default)
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Channels {
    pub angle: f64,
    pub sx: f64,
    pub sy: f64,
    pub hx: f64,
    pub hy: f64,
    pub flip_x: bool,
    pub flip_y: bool,
}
impl Default for Channels {
    fn default() -> Self {
        Self {
            angle: 0.,
            sx: 1.,
            sy: 1.,
            hx: 0.,
            hy: 0.,
            flip_x: false,
            flip_y: false,
        }
    }
}
#[derive(Default)]
pub(crate) struct MatrixMemo {
    last: Option<([u64; 5], [bool; 2], Affine)>,
}
impl Channels {
    fn matrix(self, layer: &Value, memo: Option<&mut MatrixMemo>) -> Result<Affine> {
        let mut m = Affine::default();
        if self.angle == 0.
            && self.sx == 1.
            && self.sy == 1.
            && self.hx == 0.
            && self.hy == 0.
            && !self.flip_x
            && !self.flip_y
        {
            return Ok(m);
        }
        let values = [self.angle, self.sx, self.sy, self.hx, self.hy].map(f64::to_bits);
        let flips = [self.flip_x, self.flip_y];
        if let Some((last, flags, mat)) = memo.as_ref().and_then(|m| m.last) {
            if values == last && flags == flips {
                return Ok(mat);
            }
        }
        let order = layer.get("transformOrder");
        for (i, default) in [0., 3., 2., 1.].into_iter().enumerate() {
            let op = if let Some(v) = order {
                num(v.at(i), 0.)?
            } else {
                default
            };
            let prev = m;
            if op == 0. {
                if self.flip_x {
                    m.a = -m.a;
                    m.c = -m.c
                }
                if self.flip_y {
                    m.b = -m.b;
                    m.d = -m.d
                }
            } else if op == 1. && self.angle != 0. {
                let r = self.angle * (std::f64::consts::PI / 180.);
                let (si, co) = (r.sin(), r.cos());
                m.a = co * prev.a - si * prev.b;
                m.b = si * prev.a + co * prev.b;
                m.c = co * prev.c - si * prev.d;
                m.d = si * prev.c + co * prev.d;
            } else if op == 2. {
                m.a *= self.sx;
                m.b *= self.sy;
                m.c *= self.sx;
                m.d *= self.sy;
            } else if op == 3. && (self.hx != 0. || self.hy != 0.) {
                m.a += self.hx * prev.b;
                m.b += self.hy * prev.a;
                m.c += self.hx * prev.d;
                m.d += self.hy * prev.c;
            }
        }
        if let Some(memo) = memo {
            memo.last = Some((values, flips, m));
        }
        Ok(m)
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Local {
    pub xyz: [f64; 3],
    pub ch: Channels,
    pub alpha: u32,
}
#[derive(Clone, Copy)]
pub(crate) struct World {
    pub mat: Affine,
    pub z: f64,
    pub alpha: u32,
    pub xz: bool,
    pub in_xz: bool,
    pub sync: Option<usize>,
    ch: Channels,
}
impl Default for World {
    fn default() -> Self {
        Self {
            mat: Affine::default(),
            z: 0.,
            alpha: 255,
            xz: false,
            in_xz: false,
            sync: None,
            ch: Channels::default(),
        }
    }
}
/// Exact parent input to a point-free branch. Sync nets must be evaluated
/// afresh. Comparing bits also distinguishes signed zeros.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ParentTransform {
    values: [u64; 12],
    alpha: u32,
    flags: [bool; 4],
}

impl World {
    pub fn parent_transform(self) -> Option<ParentTransform> {
        if self.sync.is_some() {
            return None;
        }
        let m = self.mat;
        let c = self.ch;
        Some(ParentTransform {
            values: [
                m.a, m.b, m.c, m.d, m.x, m.y, self.z, c.angle, c.sx, c.sy, c.hx, c.hy,
            ]
            .map(f64::to_bits),
            alpha: self.alpha,
            flags: [self.xz, self.in_xz, c.flip_x, c.flip_y],
        })
    }

    pub fn child(
        &self,
        layer: &Value,
        inherit: u32,
        xz: bool,
        p: Local,
        memo: Option<&mut MatrixMemo>,
    ) -> Result<Self> {
        let [x, y, z] = p.xyz;
        let parent = self.mat;
        let pos = parent.apply(x, if self.xz { z } else { y });
        let mut ch = p.ch;
        if inherit & 4 != 0 {
            ch.flip_x ^= self.ch.flip_x
        }
        if inherit & 8 != 0 {
            ch.flip_y ^= self.ch.flip_y
        }
        if inherit & 16 != 0 {
            ch.angle += self.ch.angle
        }
        if inherit & 32 != 0 {
            ch.sx *= self.ch.sx
        }
        if inherit & 64 != 0 {
            ch.sy *= self.ch.sy
        }
        if inherit & 128 != 0 {
            ch.hx += self.ch.hx
        }
        if inherit & 256 != 0 {
            ch.hy += self.ch.hy
        }
        let mut mat = if inherit & 0x1fc == 0x1fc {
            let q = p.ch.matrix(layer, memo)?;
            Affine {
                a: parent.a * q.a + parent.c * q.b,
                b: parent.b * q.a + parent.d * q.b,
                c: parent.a * q.c + parent.c * q.d,
                d: parent.b * q.c + parent.d * q.d,
                ..Default::default()
            }
        } else {
            ch.matrix(layer, memo)?
        };
        mat.x = pos.x;
        mat.y = if self.xz { parent.y + y } else { pos.y };
        let depth = if self.xz {
            self.z + (parent.b * x + parent.d * z)
        } else {
            self.z + z
        };
        let alpha = if inherit & 0x400 != 0 {
            p.alpha * self.alpha / 255
        } else {
            p.alpha
        };
        Ok(Self {
            mat,
            z: depth,
            alpha,
            xz,
            in_xz: self.in_xz || xz,
            sync: None,
            ch,
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Columns {
    x: [f32; 4],
    y: [f32; 4],
}

pub(crate) struct SyncNet {
    rows: [Columns; 4],
    bounds: Bounds,
    flags: u32,
}

impl SyncNet {
    pub fn new(net: &Net, bounds: Bounds, flags: u32) -> Self {
        // Synchronization uses binary32 by definition. Store each row in
        // column order once, separate from the binary64 rendering surface.
        let rows = std::array::from_fn(|i| {
            let row = &net.as_chunks::<4>().0[i];
            Columns {
                x: row.map(|p| p.x as f32),
                y: row.map(|p| p.y as f32),
            }
        });
        Self {
            rows,
            bounds,
            flags,
        }
    }

    #[inline]
    fn sample<const N: usize>(&self, u: f32, v: [[f32; 4]; N]) -> [[f32; 2]; N] {
        let h = serica_motion::binary32_bezier_weights(u);
        let mut sum = [Columns::default(); N];
        for (i, row) in self.rows.iter().enumerate() {
            // The centre and the two vertical neighbours have identical U.
            // Keep the original (control * U) * V rounding in every lane.
            for (j, hx) in h.iter().copied().enumerate() {
                let x = row.x[j] * hx;
                let y = row.y[j] * hx;
                for (dst, weights) in sum.iter_mut().zip(&v) {
                    dst.x[j] += x * weights[i];
                    dst.y[j] += y * weights[i];
                }
            }
        }
        let reduce = |a: [f32; 4]| (a[0] + a[1]) + (a[2] + a[3]);
        sum.map(|q| [reduce(q.x), reduce(q.y)])
    }
    pub fn attach(&self, xz: bool, inherit: u32, p: &mut Local) -> Result<()> {
        let b = self.bounds;
        let (w, h, ox, oy) = (b.w as f32, b.h as f32, b.ox as f32, b.oy as f32);
        let axis = if xz { 2 } else { 1 };
        let u = (p.xyz[0] as f32 + ox) / w;
        let v = (p.xyz[axis] as f32 + oy) / h;
        let rotate = self.flags & 2 != 0 && inherit & 16 != 0;
        let axes = if self.flags & 4 != 0 {
            inherit & 0x60
        } else {
            0
        };
        let weight = serica_motion::binary32_bezier_weights;
        let vertical = weight(v);
        let [x, y] = if rotate || axes != 0 {
            // Preserve the finite difference, including cancellation. An
            // analytic derivative here would change the inherited angle.
            let step = 0.0001f32;
            let [centre, lo, hi] = self.sample(u, [vertical, weight(v - step), weight(v + step)]);
            let [l] = self.sample(u - step, [vertical]);
            let [r] = self.sample(u + step, [vertical]);
            let dx = r[0] - l[0];
            let dy = r[1] - l[1];
            if rotate {
                let a = dy.atan2(dx) + (lo[0] - hi[0]).atan2(hi[1] - lo[1]);
                p.ch.angle = ((p.ch.angle + ((a * 0.5) * 360.) as f64 / std::f64::consts::TAU)
                    as f32) as f64;
            }
            if axes != 0 {
                let norm = |s: [f32; 2]| (dx * (s[1] - l[1]) - dy * (s[0] - l[0])).abs();
                let scale = (norm(lo) + norm(hi)).sqrt() / (2. * step);
                if axes & 32 != 0 {
                    p.ch.sx = (p.ch.sx as f32 * scale) as f64
                }
                if axes & 64 != 0 {
                    p.ch.sy = (p.ch.sy as f32 * scale) as f64
                }
            }
            centre
        } else {
            self.sample(u, [vertical])[0]
        };
        p.xyz[0] = (x * w - ox) as f64;
        p.xyz[axis] = (y * h - oy) as f64;
        if ![p.xyz[0], p.xyz[axis], p.ch.angle, p.ch.sx, p.ch.sy]
            .iter()
            .all(|x| x.is_finite())
        {
            return Err(Error::Unsupported("non-finite mesh synchronization"));
        }
        Ok(())
    }
}

pub(crate) fn lerp_byte(a: u32, b: u32, w: u32) -> u32 {
    let lanes = |x: u32, y: u32| {
        (256u32
            .wrapping_sub(w)
            .wrapping_mul(x & 0xff00ff)
            .wrapping_add(w.wrapping_mul(y & 0xff00ff))
            >> 8)
            & 0xff00ff
    };
    lanes(a, b) | (lanes(a >> 8, b >> 8) << 8)
}
fn modulate(value: u32, player: [f32; 4]) -> u32 {
    let b = value.to_be_bytes();
    u32::from_be_bytes(std::array::from_fn(|i| {
        let n = u32::from(b[i]) * (player[i].clamp(0., 255.) as u32);
        if i == 3 {
            (n / 255) as u8
        } else {
            (n >> 7).min(255) as u8
        }
    }))
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub mode: u32,
    pub gain: [f64; 4],
    pub opacity: f64,
    pub gray: f64,
    pub corners: Option<[u32; 4]>,
    pub parameter: f32,
}
impl Default for Material {
    fn default() -> Self {
        Self {
            mode: 0,
            gain: [1.; 4],
            opacity: 1.,
            gray: 0.,
            corners: None,
            parameter: 0.,
        }
    }
}
impl Material {
    pub fn color(&self, x: u32, y: u32, cols: u32, rows: u32) -> Option<[u8; 4]> {
        self.corners.map(|[tl, tr, bl, br]| {
            let f = 256 * y / rows;
            lerp_byte(lerp_byte(tl, bl, f), lerp_byte(tr, br, f), 256 * x / cols).to_be_bytes()
        })
    }
}
// Bound to one immutable (layer, from, to) triple by Records. Retain
// the source endpoints, not rounded deltas: channel and coordinate blending
// deliberately use different precision and different orders of operations.
pub(crate) struct LocalTrack {
    channels: [[f32; 2]; 5],
    opacity: [u32; 2],
    xyz: [[f64; 3]; 2],
    flips: [bool; 2],
    plain_coordinates: bool,
}

pub(crate) struct Key<'a> {
    a: Fields<'a>,
    b: Fields<'a>,
    pub t: f64,
    pub single: bool,
}
impl<'a> Key<'a> {
    pub fn new(pair: &FrameSelection<'a>) -> Self {
        let a = Fields::new(pair.a);
        let single = std::ptr::eq(pair.a, pair.b);
        Self {
            a,
            b: if single { a } else { Fields::new(pair.b) },
            t: pair.fraction,
            single,
        }
    }
    pub fn masks(&self) -> [u32; 2] {
        [self.a.mask, self.b.mask]
    }
    pub fn with_masks(pair: &FrameSelection<'a>, masks: [u32; 2]) -> Self {
        Self {
            a: Fields {
                value: pair.a,
                mask: masks[0],
            },
            b: Fields {
                value: pair.b,
                mask: masks[1],
            },
            t: pair.fraction,
            single: std::ptr::eq(pair.a, pair.b),
        }
    }
    pub fn offset(&self) -> Result<Point> {
        Ok(Point::new(
            self.a.read(1, "ox", 0.)?,
            self.a.read(1, "oy", 0.)?,
        ))
    }
    pub fn direct_color(&self) -> bool {
        self.single || self.a.get(1 << 15, "occ").is_none_or(Value::is_null)
    }
    pub fn cacheable(&self) -> bool {
        self.single
            || [
                (11, "ccc"),
                (12, "acc"),
                (13, "zcc"),
                (14, "scc"),
                (16, "cp"),
            ]
            .iter()
            .all(|&(bit, key)| self.a.get(1 << bit, key).is_none_or(Value::is_null))
    }
    pub fn track(&self) -> Result<LocalTrack> {
        let channel = |mask, property, def| -> Result<[f32; 2]> {
            let a = self.a.read(mask, property, def)? as f32;
            let b = if self.single {
                a
            } else {
                self.b.read(mask, property, def)? as f32
            };
            Ok([a, b])
        };
        let opacity = |v: Fields<'_>| -> Result<u32> {
            let n = v.read(1 << 10, "opa", 255.)?;
            if !(i32::MIN as f64..=u32::MAX as f64).contains(&n) {
                return Err(Error::Invalid("invalid frame opacity"));
            }
            Ok(n as i64 as u32 & 255)
        };
        let coords = |f: Fields<'_>| -> Result<[f64; 3]> {
            let mut out = [0.; 3];
            if let Some(p) = f.get(2, "coord") {
                for (i, x) in out.iter_mut().enumerate() {
                    *x = num(p.at(i), 0.)?;
                }
            }
            Ok(out)
        };
        let channels = [
            channel(16, "angle", 0.)?,
            channel(0x60, "zx", 1.)?,
            channel(0x60, "zy", 1.)?,
            channel(0x180, "sx", 0.)?,
            channel(0x180, "sy", 0.)?,
        ];
        let flips = [flag(self.a.get(12, "fx"))?, flag(self.a.get(12, "fy"))?];
        let a = opacity(self.a)?;
        let b = if self.single { a } else { opacity(self.b)? };
        let start = coords(self.a)?;
        let end = if self.single { start } else { coords(self.b)? };
        Ok(LocalTrack {
            channels,
            flips,
            opacity: [a, b],
            xyz: [start, end],
            // A present null curve still selects the legacy binary32 path.
            plain_coordinates: self.single
                || start == end
                || (self.a.get(1 << 16, "cp").is_none() && self.a.get(1 << 11, "ccc").is_none()),
        })
    }
    pub fn local(
        &self,
        owner: &'a Model,
        curves: &mut CurveCache<'a>,
        xz: bool,
        track: &LocalTrack,
    ) -> Result<Local> {
        Self::interpolate(self.t, Some(self.a), owner, curves, xz, track)
    }

    /// The compiled row proved that all easing and path fields are absent
    /// or null. Keep the track's precision choice, including explicit nulls.
    pub fn indexed_local(
        fraction: f64,
        owner: &'a Model,
        curves: &mut CurveCache<'a>,
        xz: bool,
        track: &LocalTrack,
    ) -> Result<Local> {
        Self::interpolate(fraction, None, owner, curves, xz, track)
    }

    fn interpolate(
        fraction: f64,
        fields: Option<Fields<'a>>,
        owner: &'a Model,
        curves: &mut CurveCache<'a>,
        xz: bool,
        track: &LocalTrack,
    ) -> Result<Local> {
        let field = |bit, name: &str| fields.and_then(|source| source.get(bit, name));
        let t = fraction as f32;
        let mix = |a: f32, b: f32, t: f32| a * (1. - t) + b * t;
        let mut value = |[a, mut b]: [f32; 2], bit, curve, angular: bool| -> Result<f64> {
            if a == b {
                return Ok(a as f64);
            }
            if angular {
                if b - a > 180. {
                    b -= 360.
                } else if a - b > 180. {
                    b += 360.
                }
            }
            let v = if b == a {
                a
            } else {
                mix(
                    a,
                    b,
                    curves.easing_weight(owner, field(1u32 << bit, curve), t)?,
                )
            };
            let v = if angular && v < 0. {
                v + 360.
            } else if angular && v >= 360. {
                v - 360.
            } else {
                v
            };
            Ok(v as f64)
        };
        let ch = Channels {
            angle: value(track.channels[0], 12, "acc", true)?,
            sx: value(track.channels[1], 13, "zcc", false)?,
            sy: value(track.channels[2], 13, "zcc", false)?,
            hx: value(track.channels[3], 14, "scc", false)?,
            hy: value(track.channels[4], 14, "scc", false)?,
            flip_x: track.flips[0],
            flip_y: track.flips[1],
        };
        let [a, b] = track.opacity;
        let alpha = if a == b {
            a
        } else {
            mix(a as f32, b as f32, t).round() as u32
        };
        let [mut xyz, last] = track.xyz;
        if xyz != last {
            if track.plain_coordinates {
                for i in 0..3 {
                    xyz[i] += (last[i] - xyz[i]) * fraction;
                }
            } else if fraction.abs() >= f32::EPSILON as f64 {
                let path = field(1 << 16, "cp");
                let easing = field(1 << 11, "ccc");
                let f = curves.easing_weight(owner, easing, t)?;
                let a = xyz.map(|v| v as f32);
                let b = last.map(|v| v as f32);
                xyz = std::array::from_fn(|i| mix(a[i], b[i], f) as f64);
                if let Some(path) = path.filter(|p| !p.is_null()) {
                    let [u, v] = curves.project_coordinate_path(path, f)?;
                    let i = if xz { 2 } else { 1 };
                    let (dx, dy) = (b[0] - a[0], b[i] - a[i]);
                    xyz[0] = ((a[0] + u * dx) - v * dy) as f64;
                    xyz[i] = (v * dx + (a[i] + u * dy)) as f64;
                }
            }
        }
        if !xyz.iter().all(|x| x.is_finite()) {
            return Err(Error::Invalid("nonfinite coordinate"));
        }
        Ok(Local { xyz, ch, alpha })
    }
    pub fn material(
        &self,
        owner: &'a Model,
        curves: &mut CurveCache<'a>,
        tint: [f32; 4],
        alpha: u32,
        gray: f32,
    ) -> Result<Material> {
        let bm = self.a.read(1 << 17, "bm", 16.)?;
        if !(0.0..=65535.).contains(&bm) || bm.fract() != 0. {
            return Err(Error::Invalid("blend mode"));
        }
        let mode = bm as u32 & !16;
        let doubled = bm as u32 & 16 != 0;
        if mode > 4 && !(256..=269).contains(&mode) {
            return Err(Error::Unsupported("blend mode"));
        }
        let default = if doubled { 0x808080ff } else { u32::MAX };
        let f = self.a.get(1 << 9, "color");
        let g = if self.single {
            f
        } else {
            self.b.get(1 << 9, "color")
        };
        let decode = |v: Option<&Value>| -> Result<u32> {
            let x = num(v, default as f64)?;
            if x < i32::MIN as f64 || x > u32::MAX as f64 || x.fract() != 0. {
                return Err(Error::Invalid("packed color"));
            }
            Ok(x as i64 as u32)
        };
        let corners = |v: Option<&Value>| -> Result<[u32; 4]> {
            if let Some(Value::Array(arr)) = v {
                if arr.len() < 4 {
                    return Err(Error::Invalid("missing color corners"));
                }
                Ok([
                    decode(arr.first())?,
                    decode(arr.get(1))?,
                    decode(arr.get(2))?,
                    decode(arr.get(3))?,
                ])
            } else {
                Ok([decode(v)?; 4])
            }
        };
        let mut c = corners(f)?;
        let next = corners(g)?;
        if c != next {
            let weight = (curves.easing_weight(owner, self.a.get(1 << 15, "occ"), self.t as f32)?
                as f64
                * 256.) as u32;
            for i in 0..4 {
                c[i] = lerp_byte(c[i], next[i], weight);
            }
        }
        let gradient = c.iter().any(|v| *v != c[0]);
        let rgb = if doubled { 2. } else { 1. };
        let gain = if gradient {
            [rgb, rgb, rgb, 1.]
        } else if f.is_none() && g.is_none() && tint == [128., 128., 128., 255.] && alpha == 255 {
            [1.; 4]
        } else {
            let bytes = modulate(c[0], tint).to_be_bytes();
            std::array::from_fn(|i| (if i < 3 { rgb } else { 1. }) * f64::from(bytes[i]) / 255.)
        };
        let parameter = if mode >= 268 {
            self.a.read(1 << 30, "bp", 0.)? as f32
        } else {
            0.
        };
        if !parameter.is_finite() {
            return Err(Error::Invalid("nonfinite blend parameter"));
        }
        Ok(Material {
            mode,
            gain,
            opacity: alpha as f64 / 255.,
            gray: (gray.clamp(0., 1.) * 255.) as u32 as f64 / 255.,
            corners: gradient.then(|| c.map(|c| modulate(c, tint))),
            parameter,
        })
    }
}

#[cfg(test)]
mod compiled_tracks {
    use super::*;
    use serica_motion::KeyInterval;
    fn sample(a: &Value, b: &Value, t: f64) -> Result<Local> {
        let key = Key::new(&FrameSelection {
            a,
            b,
            fraction: t,
            interval: KeyInterval::default(),
        });
        let track = key.track()?;
        key.local(&Model::default(), &mut CurveCache::default(), false, &track)
    }
    #[test]
    fn synchronized_columns_preserve_the_five_ordered_samples() {
        let step = 0.0001_f32;
        let basis = serica_motion::binary32_bezier_weights;
        for i in 0..64 {
            let net: Net = std::array::from_fn(|k| {
                let t = (k + 3 * i) as f64;
                Point::new((t * 0.21).sin(), -t / 9.63)
            });
            let sync = SyncNet::new(&net, Bounds::default(), 7);
            let scalar = |u, v| {
                let mut out = [[0f32; 2]; 4];
                for (j, x) in basis(u).into_iter().enumerate() {
                    for (k, y) in basis(v).into_iter().enumerate() {
                        let p = net[k * 4 + j];
                        out[j][0] += (p.x as f32 * x) * y;
                        out[j][1] += (p.y as f32 * x) * y;
                    }
                }
                std::array::from_fn::<_, 2, _>(|k| {
                    ((out[0][k] + out[1][k]) + (out[2][k] + out[3][k])).to_bits()
                })
            };
            for u in [-0.27, -0., 0.365, 1.0, 1.71] {
                let v = (i as f32 - 12.) / 31.;
                let v3 = [v, v - step, v + step];
                let samples = sync.sample(u, v3.map(basis));
                for (p, y) in samples.into_iter().zip(v3) {
                    assert_eq!(p.map(f32::to_bits), scalar(u, y));
                }
                for x in [u - step, u + step] {
                    assert_eq!(
                        sync.sample(x, [basis(v)])[0].map(f32::to_bits),
                        scalar(x, v)
                    );
                }
            }
        }
    }

    #[test]
    fn mixed_precision_coordinates_and_angle_wrap_keep_their_operation_order() -> Result<()> {
        let mut a = Value::Object(
            [
                (
                    "coord".into(),
                    Value::Array(vec![Value::Real(0.1), Value::Real(-1.5)]),
                ),
                ("angle".into(), Value::Int(350)),
                ("opa".into(), Value::Int(19)),
            ]
            .into_iter()
            .collect(),
        );
        let b = Value::Object(
            [
                (
                    "coord".into(),
                    Value::Array(vec![Value::Real(13.1), Value::Real(4.5)]),
                ),
                ("angle".into(), Value::Int(10)),
                ("opa".into(), Value::Int(200)),
            ]
            .into_iter()
            .collect(),
        );
        let t = 1. / 3.;
        let p = sample(&a, &b, t)?;
        assert_eq!(p.xyz[0].to_bits(), (0.1 + 13. * t).to_bits());
        assert_eq!(p.alpha, 79);
        assert_eq!(sample(&a, &b, 0.5)?.ch.angle, 0.);
        if let Value::Object(m) = &mut a {
            m.insert("ccc".into(), Value::Null);
        }
        let q = sample(&a, &b, t)?;
        let w = t as f32;
        assert_eq!(
            q.xyz[0].to_bits(),
            ((0.1f32 * (1. - w) + 13.1f32 * w) as f64).to_bits()
        );
        assert_ne!(p.xyz[0].to_bits(), q.xyz[0].to_bits());
        Ok(())
    }
    #[test]
    fn indexed_interpolation_keeps_null_and_absent_curve_precision_distinct() -> Result<()> {
        let model = Model::default();
        for explicit_null in [false, true] {
            let frame = |x, angle| {
                let mut map = std::collections::BTreeMap::new();
                map.insert("coord".into(), Value::Array(vec![Value::Real(x)]));
                map.insert("angle".into(), Value::Int(angle));
                if explicit_null {
                    map.insert("ccc".into(), Value::Null);
                }
                Value::Object(map)
            };
            let (a, b) = (frame(0.1213, 351), frame(12.4526, 6));
            for t in [0., 1e-10, 0.131, 0.9859, 1.] {
                let key = Key::new(&FrameSelection {
                    a: &a,
                    b: &b,
                    fraction: t,
                    interval: KeyInterval::default(),
                });
                assert!(key.cacheable());
                let track = key.track()?;
                let got = Key::indexed_local(t, &model, &mut CurveCache::default(), false, &track)?;
                let reference = sample(&a, &b, t)?;
                assert_eq!(got.xyz.map(f64::to_bits), reference.xyz.map(f64::to_bits));
                assert_eq!(got.ch.angle.to_bits(), reference.ch.angle.to_bits());
            }
        }
        Ok(())
    }

    #[test]
    fn cached_matrix_tracks_flips_inheritance_and_sign_bits() -> Result<()> {
        let mut memo = MatrixMemo::default();
        let layer = Value::Object(
            [(
                "transformOrder".into(),
                Value::Array(vec![
                    Value::Int(2),
                    Value::Int(1),
                    Value::Int(3),
                    Value::Int(0),
                ]),
            )]
            .into_iter()
            .collect(),
        );
        let mut p = World::default();
        let bits = |v: Affine| [v.a, v.b, v.c, v.d, v.x, v.y].map(f64::to_bits);
        for a in [0., 19., 19., -5., 0., -0., 0.] {
            p.ch.angle = a;
            for inherit in [0x7fc, 0x6fc, 0x414] {
                for flip_y in [true, true, false] {
                    let local = Local {
                        ch: Channels {
                            flip_y,
                            sx: -2.,
                            angle: a,
                            hx: 0.5,
                            ..Default::default()
                        },
                        alpha: 77,
                        xyz: [-2., 6., 5.],
                    };
                    let direct = p.child(&layer, inherit, false, local, None)?;
                    let stored = p.child(&layer, inherit, false, local, Some(&mut memo))?;
                    assert_eq!(bits(direct.mat), bits(stored.mat));
                }
            }
        }
        Ok(())
    }
}
