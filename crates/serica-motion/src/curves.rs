// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{finite, Error, Model, Result, Value};
use std::{collections::BTreeMap, marker::PhantomData};

type Variables = BTreeMap<String, f32>;
fn operators(layer: &Value) -> Result<&[Value]> {
    let combo = layer.field("meshCombinator");
    if combo.is_null() {
        return Ok(&[]);
    }
    let ops = combo.field("combinatorList").as_array()?;
    if ops.len() > 1024 {
        return Err(Error::Limit("PSB mesh operators"));
    }
    Ok(ops)
}
struct Binding<'a> {
    var: &'a Value,
    key: &'a str,
    count: usize,
}
impl<'a> Binding<'a> {
    fn read(op: &'a Value) -> Result<Self> {
        let var = op.required("variable")?;
        let key = var.field("key").as_str()?;
        let Value::Int(n) = var.field("meshCount") else {
            return Err(Error::Invalid("mesh sample count"));
        };
        if *n < 1 {
            return Err(Error::Invalid("mesh sample count"));
        }
        if *n > 65536 {
            return Err(Error::Limit("mesh sample count"));
        }
        Ok(Self {
            var,
            key,
            count: *n as usize,
        })
    }
    fn value(&self, vars: &Variables) -> f32 {
        vars.get(self.key).copied().unwrap_or_default()
    }
    fn index(&self, v: f32) -> Result<f32> {
        let begin = self.var.field("rangeBegin").finite()?;
        let end = self.var.field("rangeEnd").finite()?;
        sample_index(begin, end, self.count, v)
    }
}

fn sample_index(begin: f32, end: f32, count: usize, v: f32) -> Result<f32> {
    if end <= begin || !(end - begin).is_finite() {
        return Err(Error::Invalid("mesh range"));
    }
    Ok(((finite(v)? - begin) / (end - begin)).clamp(0., 1.) * (count - 1) as f32)
}

/// Only cache well-formed channels. An invalid optional binding must be
/// diagnosed by the original, ordered evaluator at the point it is used.
#[derive(Clone, Debug)]
pub(crate) struct MeshChannel {
    key: String,
    begin: f32,
    end: f32,
    count: usize,
}
impl MeshChannel {
    pub(crate) fn append(
        layer: &Value,
        channels: &mut Vec<Self>,
        sources: &mut Vec<Option<MeshSource>>,
    ) -> Result<()> {
        for op in operators(layer)? {
            let b = Binding::read(op)?;
            if b.key.len() > 256 || channels.len() >= 4096 {
                return Err(Error::Limit("mesh channel cache"));
            }
            let begin = b.var.field("rangeBegin").finite()?;
            let end = b.var.field("rangeEnd").finite()?;
            sample_index(begin, end, b.count, begin)?;
            // A malformed or unrecognized source is reported only when
            // actually sampled, in the original operator order.
            sources.push(MeshSource::read(op, b.count).ok());
            channels.push(Self {
                key: b.key.to_owned(),
                begin,
                end,
                count: b.count,
            });
        }
        Ok(())
    }
    pub(crate) fn identity(&self) -> (&str, u32, u32, usize) {
        (
            &self.key,
            self.begin.to_bits(),
            self.end.to_bits(),
            self.count,
        )
    }
    pub(crate) fn value(&self, vars: &Variables) -> f32 {
        vars.get(&self.key).copied().unwrap_or_default()
    }
    pub(crate) fn changed(&self, before: &Variables, after: &Variables) -> Result<bool> {
        let (a, b) = (self.value(before), self.value(after));
        let index = |v| sample_index(self.begin, self.end, self.count, v);
        Ok(a != b && index(a)? != index(b)?)
    }
}

pub fn mesh_samples_changed(layer: &Value, before: &Variables, after: &Variables) -> Result<bool> {
    for op in operators(layer)? {
        let binding = Binding::read(op)?;
        let (a, b) = (binding.value(before), binding.value(after));
        if a != b && binding.index(a)? != binding.index(b)? {
            return Ok(true);
        }
    }
    Ok(false)
}
#[derive(Debug)]
pub(crate) struct MeshSource {
    chunk: u32,
    neutral: i64,
}
impl MeshSource {
    fn read(op: &Value, count: usize) -> Result<Self> {
        check_mesh_type(op)?;
        Ok(Self {
            chunk: mesh_chunk(op)?,
            neutral: neutral_index(op, count)?,
        })
    }
}
fn check_mesh_type(op: &Value) -> Result<()> {
    if !matches!(op.get("meshType"), None | Some(Value::Int(1))) {
        return Err(Error::Unsupported("mesh operator type"));
    }
    Ok(())
}
fn mesh_chunk(op: &Value) -> Result<u32> {
    match op.required("rawMeshList")? {
        Value::ExtraChunk(idx) => Ok(*idx),
        _ => Err(Error::Unsupported(
            "mesh operator requires a PSB v4 resource",
        )),
    }
}
fn neutral_index(op: &Value, count: usize) -> Result<i64> {
    match op.get("neutralIndex") {
        None => Ok(-1),
        Some(Value::Int(n)) if *n >= -1 && *n < count as i64 => Ok(*n),
        _ => Err(Error::Invalid("mesh neutral index")),
    }
}

struct Sample<'a> {
    data: &'a [u8],
    index: f32,
    neutral: i64,
}
fn mesh_data(archive: &Model, chunk: u32, count: usize) -> Result<&[u8]> {
    let raw = archive
        .extra_chunks
        .get(chunk as usize)
        .ok_or(Error::Invalid("mesh chunk"))?;
    if raw.len() != 128 * count {
        return Err(Error::Invalid("mesh resource size"));
    }
    Ok(raw)
}

/// Captured variable values are shared between the cache key and the
/// evaluator. Channel indices may be shared, PSB source rows never are.
pub struct MeshInputs<'a> {
    pub(crate) channels: &'a [MeshChannel],
    pub(crate) sources: &'a [Option<MeshSource>],
    pub(crate) slots: &'a [u16],
    pub(crate) bits: [u32; 8],
}
impl MeshInputs<'_> {
    pub fn bits(&self) -> [u32; 8] {
        self.bits
    }
    pub fn evaluate(&self, archive: &Model) -> Result<Option<[f32; 32]>> {
        accumulate(self.slots.iter().zip(self.sources).zip(self.bits).map(
            |((&slot, source), bits)| {
                let ch = &self.channels[usize::from(slot)];
                let src = source
                    .as_ref()
                    .ok_or(Error::Invalid("unresolved mesh source"))?;
                Ok(Sample {
                    data: mesh_data(archive, src.chunk, ch.count)?,
                    index: sample_index(ch.begin, ch.end, ch.count, f32::from_bits(bits))?,
                    neutral: src.neutral,
                })
            },
        ))
    }
}

pub fn combined_patch(
    archive: &Model,
    layer: &Value,
    variables: &Variables,
) -> Result<Option<[f32; 32]>> {
    accumulate(operators(layer)?.iter().map(|op| {
        check_mesh_type(op)?;
        let b = Binding::read(op)?;
        Ok(Sample {
            data: mesh_data(archive, mesh_chunk(op)?, b.count)?,
            index: b.index(b.value(variables))?,
            neutral: neutral_index(op, b.count)?,
        })
    }))
}

// Decode only referenced rows, including when the last sample is exact.
// Integer PSB order and the two binary32 products are part of the format.
fn accumulate<'a>(samples: impl Iterator<Item = Result<Sample<'a>>>) -> Result<Option<[f32; 32]>> {
    let mut out = [0.; 32];
    let mut neutral = true;
    for (i, sample) in samples.enumerate() {
        let Sample {
            data,
            index,
            neutral: reset,
        } = sample?;
        let lower = index as usize;
        let weight = index - lower as f32;
        let exact = weight < f32::EPSILON;
        neutral &= exact && lower as i64 == reset;
        let rows = data.as_chunks::<128>().0;
        let read = |k: usize| -> Result<&[[u8; 4]]> {
            let row = rows.get(k).ok_or(Error::Invalid("mesh vertex"))?;
            Ok(row.as_chunks::<4>().0)
        };
        let lo = read(lower)?;
        let hi = if exact { None } else { Some(read(lower + 1)?) };
        for (k, dst) in out.iter_mut().enumerate() {
            let a = finite(f32::from_le_bytes(lo[k]))?;
            let v = if let Some(upper) = hi {
                a * (1. - weight) + finite(f32::from_le_bytes(upper[k]))? * weight
            } else {
                a
            };
            *dst = finite(if i == 0 { v } else { *dst + v })?;
        }
    }
    Ok((!neutral).then_some(out))
}

/// The nested products are deliberately not reassociated or fused.
pub fn binary32_bezier_weights(t: f32) -> [f32; 4] {
    let u = 1. - t;
    let k = 3. * u;
    [u * (u * u), t * (u * k), t * (t * k), t * (t * t)]
}

#[derive(Clone, Copy, Debug)]
struct Knot {
    x: f32,
    y: f32,
    curvature: f32,
}
#[derive(Clone, Debug)]
struct Spline(Vec<Knot>);
impl Spline {
    fn read(v: &Value, left: &mut usize) -> Result<Self> {
        let (x, y, p) = (
            v.field("x").as_array()?,
            v.field("y").as_array()?,
            v.field("p").as_array()?,
        );
        if x.len() < 2 || y.len() != x.len() || p.len() != x.len() {
            return Err(Error::Unsupported("PSB spline layout"));
        }
        *left = left
            .checked_sub(x.len())
            .ok_or(Error::Limit("PSB spline points"))?;
        let mut out = Vec::<Knot>::with_capacity(x.len());
        for i in 0..x.len() {
            let knot = Knot {
                x: x[i].finite()?,
                y: y[i].finite()?,
                curvature: p[i].finite()?,
            };
            if out.last().is_some_and(|prev| prev.x >= knot.x) {
                return Err(Error::Unsupported("unordered PSB spline"));
            }
            out.push(knot);
        }
        Ok(Self(out))
    }
    fn first(&self) -> Knot {
        self.0[0]
    }
    fn last(&self) -> Knot {
        self.0[self.0.len() - 1]
    }
    fn project(&self, t: f32) -> Result<f32> {
        finite(t)?;
        if t <= self.first().x {
            return Ok(self.first().y);
        }
        if t >= self.last().x {
            return Ok(self.last().y);
        }
        let i = self.0.partition_point(|k| k.x < t);
        let (left, right) = (self.0[i - 1], self.0[i]);
        let h = right.x - left.x;
        let b = (t - left.x) / h;
        let a = 1. - b;
        let linear = b * right.y + a * left.y;
        let s = left.curvature * (a * (a * a) - a);
        let e = right.curvature * (b * (b * b) - b);
        finite(linear + (h * h) * (e + s) / 6.)
    }
}
#[derive(Clone, Debug)]
struct Path {
    time: Vec<f32>,
    control: Vec<[f32; 2]>,
    splines: Vec<Spline>,
}
impl Path {
    fn read(v: &Value, left: &mut usize) -> Result<Self> {
        let (x, y) = (v.field("x").as_array()?, v.field("y").as_array()?);
        let (t, s) = (v.field("t").as_array()?, v.field("s").as_array()?);
        if s.is_empty()
            || t.len() != s.len() + 1
            || x.len() != s.len() * 3 + 1
            || x.len() != y.len()
        {
            return Err(Error::Unsupported("PSB path layout"));
        }
        *left = left
            .checked_sub(x.len())
            .ok_or(Error::Limit("PSB curve points"))?;
        let time = t.iter().map(Value::finite).collect::<Result<Vec<_>>>()?;
        if time.windows(2).any(|ts| ts[1] <= ts[0]) {
            return Err(Error::Unsupported("PSB path times"));
        }
        let control = x
            .iter()
            .zip(y)
            .map(|(x, y)| Ok([x.finite()?, y.finite()?]))
            .collect::<Result<_>>()?;
        let splines = s
            .iter()
            .map(|seg| Spline::read(seg, left))
            .collect::<Result<_>>()?;
        Ok(Self {
            time,
            control,
            splines,
        })
    }
    fn project(&self, t: f32) -> Result<[f32; 2]> {
        finite(t)?;
        if t < self.time[0] || t > self.time[self.time.len() - 1] {
            return Err(Error::Unsupported("PSB path coverage"));
        }
        let i = self.time[1..].partition_point(|v| *v < t);
        let u = self.splines[i].project((t - self.time[i]) / (self.time[i + 1] - self.time[i]))?;
        let mut p = [0.; 2];
        for (j, w) in binary32_bezier_weights(u).into_iter().enumerate() {
            let pair = self.control[3 * i + j];
            p[0] += w * pair[0];
            p[1] += w * pair[1];
        }
        Ok([finite(p[0])?, finite(p[1])?])
    }
}

/// A cache is scoped to one traversal. The lifetime keeps immutable source
/// addresses stable, even when more than one archive contributes a curve.
#[derive(Debug)]
pub struct CurveCache<'a> {
    curves: BTreeMap<usize, Vec<Spline>>,
    paths: BTreeMap<usize, Path>,
    remaining: usize,
    _borrow: PhantomData<&'a Value>,
}
impl Default for CurveCache<'_> {
    fn default() -> Self {
        Self {
            curves: BTreeMap::new(),
            paths: BTreeMap::new(),
            remaining: 65536,
            _borrow: PhantomData,
        }
    }
}
impl<'a> CurveCache<'a> {
    pub fn easing_weight(
        &mut self,
        archive: &'a Model,
        index: Option<&Value>,
        t: f32,
    ) -> Result<f32> {
        finite(t)?;
        let idx = match index {
            None | Some(Value::Null) => return Ok(t),
            Some(Value::Int(i)) if *i >= 0 && (*i as u64) < archive.easing.len() as u64 => {
                *i as usize
            }
            _ => return Err(Error::Invalid("PSB easing index")),
        };
        let entry = &archive.easing[idx];
        let key = entry as *const Value as usize;
        let segments = match self.curves.entry(key) {
            std::collections::btree_map::Entry::Occupied(v) => v.into_mut(),
            std::collections::btree_map::Entry::Vacant(slot) => {
                let mut segments = Vec::<Spline>::new();
                for s in entry.as_array()? {
                    let segment = Spline::read(s, &mut self.remaining)?;
                    if let Some(prev) = segments.last() {
                        let (a, b) = (prev.last(), segment.first());
                        if a.x != b.x || a.y != b.y {
                            return Err(Error::Unsupported("discontinuous PSB curve"));
                        }
                    }
                    segments.push(segment);
                }
                slot.insert(segments)
            }
        };
        let i = segments.partition_point(|s| s.last().x < t);
        let seg = segments
            .get(i)
            .filter(|s| t >= s.first().x)
            .ok_or(Error::Unsupported("PSB easing coverage"))?;
        seg.project(t)
    }
    pub fn project_coordinate_path(&mut self, path: &'a Value, t: f32) -> Result<[f32; 2]> {
        let key = path as *const Value as usize;
        let item = match self.paths.entry(key) {
            std::collections::btree_map::Entry::Occupied(v) => v.into_mut(),
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Path::read(path, &mut self.remaining)?)
            }
        };
        item.project(t)
    }
}
