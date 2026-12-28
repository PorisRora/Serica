// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{finite, mesh_samples_changed, Error, Icon, Model, Result, Texture, Value};
use std::{collections::BTreeMap, sync::Arc};

pub type Points = BTreeMap<String, [f32; 2]>;
/// Per-player physics input slots. Binding names and controller indices are
/// immutable. Only the small array of coordinates is cleared between poses.
#[derive(Debug, Clone, Default)]
pub struct AnchorSlots {
    names: Arc<BTreeMap<String, usize>>,
    positions: Vec<Option<[f32; 2]>>,
}
impl AnchorSlots {
    pub(crate) fn bind(&mut self, name: &str) -> usize {
        if let Some(&slot) = self.names.get(name) {
            return slot;
        }
        let slot = self.positions.len();
        Arc::make_mut(&mut self.names).insert(name.to_owned(), slot);
        self.positions.push(None);
        slot
    }
    pub fn clear(&mut self) {
        self.positions.fill(None);
    }
    /// Only named physics inputs consume coordinates. Duplicate labels are
    /// first-wins until the next clear, even across nested motions.
    pub fn needs(&self, name: &str) -> bool {
        self.names
            .get(name)
            .is_some_and(|&i| self.positions[i].is_none())
    }
    pub fn first(&mut self, name: &str, p: [f32; 2]) {
        if let Some(&slot) = self.names.get(name) {
            self.positions[slot].get_or_insert(p);
        }
    }
    pub fn mirror_x(&mut self) {
        for p in self.positions.iter_mut().flatten() {
            p[0] = -p[0];
        }
    }
    pub(crate) fn get(&self, i: usize) -> Option<[f32; 2]> {
        self.positions.get(i).copied().flatten()
    }
}
pub type AnchorEvaluator<'a> =
    dyn FnMut(&Model, &Pose, &FrameCache, &mut AnchorSlots) -> Result<()> + 'a;

pub type VariableRanges = BTreeMap<String, [f32; 2]>;
pub type PointSampler = fn(&Model, &Pose) -> Result<Points>;
pub type CachedPointSampler = fn(&Model, &Pose, &FrameCache) -> Result<Points>;
/// Borrowed during one staged tick. The renderer can supply reusable storage
/// without storing pointers to its data inside a cloneable playback snapshot.
pub type PointEvaluator<'a> = dyn FnMut(&Model, &Pose, &FrameCache) -> Result<Points> + 'a;

#[derive(Clone, Debug, PartialEq)]
pub struct Pose {
    pub variables: BTreeMap<String, f32>,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub mesh_ratio: f32,
    pub rot: f32,
    pub grayscale: f32,
    pub color: [f32; 4],
    pub smoothing: bool,
}
impl Default for Pose {
    fn default() -> Self {
        Self {
            variables: BTreeMap::new(),
            x: 0.,
            y: 0.,
            scale: 1.,
            mesh_ratio: 1.,
            rot: 0.,
            grayscale: 0.,
            color: [128., 128., 128., 255.],
            smoothing: false,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct MotionRef<'a> {
    pub archive: &'a Model,
    pub value: &'a Value,
}
pub fn find_motion<'a>(
    model: &'a Model,
    owner: Option<&'a Model>,
    chara: &str,
    name: &str,
) -> Option<MotionRef<'a>> {
    let lookup = |archive: &'a Model| {
        let value = archive.object.get(chara)?.get("motion")?.get(name)?;
        Some(MotionRef { archive, value })
    };
    if model.archives.is_empty() {
        return lookup(model);
    }
    owner.and_then(lookup).or_else(|| {
        model
            .archives
            .iter()
            .map(Arc::as_ref)
            .filter(|m| !owner.is_some_and(|own| std::ptr::eq(own, *m)))
            .find_map(lookup)
    })
}
fn base_motion(model: &Model) -> Option<MotionRef<'_>> {
    let p = model.primary_archive();
    find_motion(model, None, &p.base_chara, &p.base_motion)
}
pub fn has_base_motion(model: &Model) -> bool {
    base_motion(model).is_some()
}
pub fn submotion<'a>(
    model: &'a Model,
    owner: &'a Model,
    content: &Value,
) -> Result<(MotionRef<'a>, f64)> {
    let offset = content.field("motion").field("timeOffset").number_or(0.)?;
    let sub = find_motion(
        model,
        Some(owner),
        content.field("src").text(),
        content.field("icon").text(),
    )
    .ok_or(Error::Invalid("unresolved PSB submotion"))?;
    Ok((sub, offset))
}

pub fn find_icon<'a>(
    model: &'a Model,
    owner: &'a Model,
    source: &str,
    icon: &str,
) -> Result<Option<(&'a Texture, &'a Icon)>> {
    let (mut src, mut label) = (source, icon);
    let mut key = String::new();
    // Owner misses carry remapped labels into the registered archive search.
    let archives = std::iter::once(owner)
        .chain(model.archives.iter().map(Arc::as_ref))
        .chain(model.archives.is_empty().then_some(owner));
    for archive in archives {
        if !archive.source_icon_renames.is_null() {
            key.clear();
            key.push_str(src);
            key.push('/');
            key.push_str(label);
            if let Some(pair) = archive.source_icon_renames.get(&key) {
                let [a, b, ..] = pair.as_array()? else {
                    return Err(Error::Invalid("PSB icon rename"));
                };
                src = a.as_str()?;
                label = b.as_str()?;
            }
        }
        if let Some(atlas) = archive.sources.get(src) {
            if let Some(found) = atlas.icons.get(label) {
                return Ok(Some((&atlas.texture, found)));
            }
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyInterval {
    pub lower: f64,
    pub upper: f64,
    pub from: f64,
    pub to: f64,
}
impl Default for KeyInterval {
    fn default() -> Self {
        Self {
            lower: f64::NEG_INFINITY,
            upper: f64::INFINITY,
            from: 0.,
            to: 0.,
        }
    }
}
impl KeyInterval {
    pub fn includes(&self, t: f64) -> bool {
        self.lower <= t && t < self.upper
    }
    fn weight(&self, t: f64) -> f64 {
        if self.to > self.from {
            ((t - self.from) / (self.to - self.from)).clamp(0., 1.)
        } else {
            0.
        }
    }
    fn raw_weight(&self, t: f64) -> f32 {
        let (start, end) = (self.from as f32, self.to as f32);
        if end > start {
            (t as f32 - start) / (end - start)
        } else {
            0.
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct FrameSelection<'a> {
    pub a: &'a Value,
    pub b: &'a Value,
    pub fraction: f64,
    pub interval: KeyInterval,
}
#[derive(Clone, Copy, Debug)]
struct Parameter<'a> {
    name: &'a str,
    begin: f32,
    end: f32,
    division: f32,
    discrete: bool,
}
impl<'a> Parameter<'a> {
    fn read(owner: &Value, motion: &'a Value) -> Result<Option<Self>> {
        let i = match owner.field("parameterize") {
            Value::Null => return Ok(None),
            Value::Int(i) => {
                usize::try_from(*i).map_err(|_| Error::Invalid("PSB parameter index"))?
            }
            _ => return Err(Error::Invalid("PSB parameter index")),
        };
        let p = motion
            .field("parameter")
            .at(i)
            .ok_or(Error::Invalid("PSB parameter index"))?;
        if !p.field("enabled").flag_or(true)? {
            return Ok(None);
        }
        Ok(Some(Self {
            name: p.field("id").text(),
            begin: finite(p.field("rangeBegin").number_or(0.)? as f32)?,
            end: finite(p.field("rangeEnd").number_or(0.)? as f32)?,
            division: finite(p.field("division").number_or(0.)? as f32)?,
            discrete: p.field("discretization").flag_or(false)?,
        }))
    }
    fn map(self, pose: &Pose) -> Result<f64> {
        let mut v = finite(pose.variables.get(self.name).copied().unwrap_or(0.))?;
        if self.discrete {
            v = v.trunc();
        }
        v = v.clamp(self.begin.min(self.end), self.begin.max(self.end));
        if self.begin == self.end || self.division <= 0. {
            return Ok(0.);
        }
        // Preserve the two binary32 rounding boundaries, including reversed ranges.
        Ok(finite((self.division * (v - self.begin)) / (self.end - self.begin))? as f64)
    }
}
pub fn parameter_frame(owner: &Value, motion: &Value, pose: &Pose, frame: f64) -> Result<f64> {
    if let Some(p) = Parameter::read(owner, motion)? {
        return p.map(pose);
    }
    if !frame.is_finite() {
        return Err(Error::Invalid("PSB frame time"));
    }
    Ok(frame)
}
#[derive(Clone, Copy, Debug, Default)]
struct Keys {
    indices: Option<(usize, usize)>,
    span: KeyInterval,
}
impl Keys {
    fn search(layer: &Value, time: f64) -> Result<Self> {
        if !time.is_finite() {
            return Err(Error::Invalid("PSB frame time"));
        }
        let frames = layer.field("frameList").array();
        let mut out = Self::default();
        let (mut lower, mut upper) = (0, frames.len());
        // Keep every upper-bound decision in the cache interval. Sparse or
        // duplicated authored times are allowed and need not be normalized.
        while lower < upper {
            let mid = lower + (upper - lower) / 2;
            let key = frames[mid].field("time").number_or(0.)?;
            if time < key {
                out.span.upper = out.span.upper.min(key);
                upper = mid;
            } else {
                out.span.lower = out.span.lower.max(key);
                lower = mid + 1;
            }
        }
        if lower == 0 {
            return Ok(out);
        }
        let i = lower - 1;
        let key = &frames[i];
        if key.field("content").is_null() {
            return Ok(out);
        }
        out.indices = Some((i, i));
        if lower < frames.len() && key.field("type").number_or(0.)? == 3. {
            let next = &frames[lower];
            let a = key.field("time").number_or(0.)?;
            let b = next.field("time").number_or(0.)?;
            if !next.field("content").is_null() && b > a {
                out.indices = Some((i, lower));
                out.span.from = a;
                out.span.to = b;
            }
        }
        Ok(out)
    }
    fn selection(self, layer: &Value, time: f64) -> Option<FrameSelection<'_>> {
        let (i, j) = self.indices?;
        let frames = layer.field("frameList");
        let a = frames.at(i)?.get("content")?;
        let b = if i == j {
            a
        } else {
            frames.at(j)?.get("content")?
        };
        Some(FrameSelection {
            a,
            b,
            fraction: self.span.weight(time),
            interval: self.span,
        })
    }
}
/// Short-lived index into the immutable layer used to evaluate a playback
/// row. Never keep this borrow (or its contents) in a saved player.
#[derive(Clone, Copy)]
pub struct IndexedSelection<'a> {
    layer: &'a Value,
    keys: Keys,
    time: f64,
}
impl<'a> IndexedSelection<'a> {
    /// Ordinals are local to this layer. Compare them only on the same node.
    pub fn indices(&self) -> Option<(usize, usize)> {
        self.keys.indices
    }
    pub fn fraction(&self) -> f64 {
        self.keys.span.weight(self.time)
    }
    pub fn resolve(&self) -> Option<FrameSelection<'a>> {
        self.keys.selection(self.layer, self.time)
    }
}

pub fn select_frame(layer: &Value, time: f64) -> Result<Option<FrameSelection<'_>>> {
    Ok(Keys::search(layer, time)?.selection(layer, time))
}

// Iterative traversal keeps even cyclic submotion definitions off the host stack.
// Sibling iterators occupy one slot per ancestor, independent of layer width.
struct Level<'a> {
    motion: MotionRef<'a>,
    time: f64,
    depth: usize,
    layers: std::slice::Iter<'a, Value>,
}
impl<'a> Level<'a> {
    fn new(motion: MotionRef<'a>, pose: &Pose, offset: f64, depth: usize) -> Result<Self> {
        let time = parameter_frame(motion.value, motion.value, pose, offset)?;
        Ok(Self {
            motion,
            time,
            depth,
            layers: motion.value.field("layer").array().iter(),
        })
    }
}
struct Descend<'a> {
    children: &'a [Value],
    motion: Option<&'a Value>,
}

fn walk<'a>(
    model: &'a Model,
    pose: &Pose,
    mut enter: impl FnMut(&'a Value) -> Result<()>,
    mut visit: impl FnMut(&'a Value, MotionRef<'a>, f64) -> Result<Descend<'a>>,
) -> Result<()> {
    let Some(base) = base_motion(model) else {
        return Ok(());
    };
    enter(base.value)?;
    let mut stack = vec![Level::new(base, pose, 0., 0)?];
    let mut visited = 0usize;
    while let Some(level) = stack.last_mut() {
        let Some(layer) = level.layers.next() else {
            stack.pop();
            continue;
        };
        visited += 1;
        let (motion, time, depth) = (level.motion, level.time, level.depth);
        if depth > 96 || visited > 65536 {
            return Err(Error::Limit("PSB motion expansion"));
        }
        let next = visit(layer, motion, time)?;
        if !next.children.is_empty() {
            stack.push(Level {
                motion,
                time,
                depth: depth + 1,
                layers: next.children.iter(),
            });
        }
        if let Some(content) = next.motion {
            let offset = content.field("motion").field("timeOffset").number_or(0.)?;
            if let Some(sub) = find_motion(
                model,
                Some(motion.archive),
                content.field("src").text(),
                content.field("icon").text(),
            ) {
                enter(sub.value)?;
                stack.push(Level::new(sub, pose, offset, depth + 1)?);
            }
        }
    }
    Ok(())
}
pub fn motion_variable_ranges(model: &Model, pose: &Pose) -> Result<VariableRanges> {
    let ranges = std::cell::RefCell::new(VariableRanges::new());
    let add = |v: &Value, key: &str| -> Result<()> {
        let Value::String(name) = v.field(key) else {
            return Ok(());
        };
        let a = finite(v.field("rangeBegin").number_or(0.)? as f32)?;
        let b = finite(v.field("rangeEnd").number_or(0.)? as f32)?;
        let mut ranges = ranges.borrow_mut();
        let bounds = ranges
            .entry(name.to_owned())
            .or_insert([f32::MAX, -f32::MAX]);
        bounds[0] = bounds[0].min(a.min(b));
        bounds[1] = bounds[1].max(a.max(b));
        Ok(())
    };
    walk(
        model,
        pose,
        |motion| {
            for p in motion.field("parameter").array() {
                add(p, "id")?;
            }
            Ok(())
        },
        |layer, owner, frame| {
            let time = parameter_frame(layer, owner.value, pose, frame)?;
            let mesh = layer.field("meshCombinator");
            if !mesh.is_null() && layer.field("meshTransform").number_or(0.)? != 0. {
                for op in mesh.field("combinatorList").array() {
                    add(op.field("variable"), "key")?;
                }
            }
            let selected = select_frame(layer, time)?;
            let motion = if selected.is_some() && layer.field("type").number_or(0.)? == 3. {
                selected.map(|p| p.a)
            } else {
                None
            };
            Ok(Descend {
                children: layer.field("children").array(),
                motion,
            })
        },
    )?;
    Ok(ranges.into_inner())
}

#[derive(Clone, Debug)]
struct CachedParameter {
    name: Arc<str>,
    begin: f32,
    end: f32,
    division: f32,
    discrete: bool,
}
impl CachedParameter {
    fn from_borrowed(p: Parameter<'_>) -> Self {
        Self {
            name: Arc::from(p.name),
            begin: p.begin,
            end: p.end,
            division: p.division,
            discrete: p.discrete,
        }
    }
    fn identity(&self) -> (&str, [u32; 3], bool) {
        (
            &self.name,
            [
                self.begin.to_bits(),
                self.end.to_bits(),
                self.division.to_bits(),
            ],
            self.discrete,
        )
    }
    fn time(&self, pose: &Pose) -> Result<f64> {
        Parameter {
            name: &self.name,
            begin: self.begin,
            end: self.end,
            division: self.division,
            discrete: self.discrete,
        }
        .map(pose)
    }
}
#[derive(Clone, Debug)]
struct Row {
    layer: usize,
    motion: usize,
    keys: Keys,
    parameter: Option<CachedParameter>,
    raw: f32,
    time: f64,
    branch: bool,
    has_children: bool,
    ground: bool,
    operator: bool,
}
fn identity(v: &Value) -> usize {
    v as *const Value as usize
}
impl Row {
    fn update_weight(&self, time: f64, rebuild: bool) -> (f32, bool) {
        let raw = self.keys.span.raw_weight(time);
        let dirty = rebuild || (self.raw - raw).abs() >= f32::EPSILON;
        (
            if !dirty && raw >= f32::EPSILON {
                self.raw
            } else {
                raw
            },
            dirty,
        )
    }
    fn matches(&self, layer: &Value, motion: &Value) -> bool {
        self.layer == identity(layer) && self.motion == identity(motion)
    }
    fn time(&self, pose: &Pose, frame: f64) -> Result<f64> {
        match &self.parameter {
            Some(p) => p.time(pose),
            None => Ok(frame),
        }
    }
}

/// Exact input to one layer selection. Comparable only while the same immutable
/// model is retained. No pointers are exposed, dereferenced, or serialized.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SelectionStamp {
    layer: usize,
    motion: usize,
    time: u64,
}

const MAX_MOTION_CLOCKS: usize = 64;
#[derive(Debug, Default)]
struct MotionClocks {
    by_id: BTreeMap<usize, u8>,
    definitions: Vec<CachedParameter>,
    overflow: bool,
}
impl MotionClocks {
    fn record(&mut self, motion: &Value) -> Result<()> {
        if self.overflow || self.by_id.contains_key(&identity(motion)) {
            return Ok(());
        }
        let Some(p) = Parameter::read(motion, motion)? else {
            return Ok(());
        };
        if p.name.len() > 256 || self.definitions.len() >= MAX_MOTION_CLOCKS {
            self.overflow = true;
            return Ok(());
        }
        self.by_id
            .insert(identity(motion), self.definitions.len() as u8);
        self.definitions.push(CachedParameter::from_borrowed(p));
        Ok(())
    }
}
#[derive(Debug)]
struct ScheduleEntry {
    // A resolved layer or motion clock. None means a constant frame.
    clock: Option<u16>,
    inputs: std::ops::Range<usize>,
}

/// A traversal remains valid while *every* upper-bound interval (including
/// empty and type-3 layers) holds. A change in the selected submotion must
/// rebuild the remaining traversal before any new pose is published.
#[derive(Default, Debug)]
struct PlaybackPlan {
    channels: Vec<crate::curves::MeshChannel>,
    // One link per operator, in original PSB order, including duplicates.
    mesh_slots: Vec<u16>,
    sources: Vec<Option<crate::curves::MeshSource>>,
    ranges: Vec<ScheduleEntry>,
    motion_clocks: Vec<CachedParameter>,
}
// Keep stack use independent of malformed or very large input models.
// Excess clocks leave the evaluator on the ordinary ordered walk.
const MAX_CLOCK_SLOTS: usize = 512;
const MAX_MESH_INPUTS: usize = 4096;
impl PlaybackPlan {
    fn seal(&mut self, rows: &[Row], clocks: &MotionClocks) -> bool {
        // The keys borrow immutable definitions only while building. The
        // resulting plan owns its descriptors and uses small dense IDs.
        let mut ids = BTreeMap::new();
        for motion in &clocks.definitions {
            ids.entry(motion.identity()).or_insert_with(|| {
                self.motion_clocks.push(motion.clone());
                (self.motion_clocks.len() - 1) as u16
            });
        }
        for (entry, row) in self.ranges.iter_mut().zip(rows) {
            let bound = row.parameter.as_ref().or_else(|| {
                clocks
                    .by_id
                    .get(&row.motion)
                    .map(|id| &clocks.definitions[usize::from(*id)])
            });
            if let Some(p) = bound {
                let key = p.identity();
                let slot = if let Some(&slot) = ids.get(&key) {
                    slot
                } else {
                    if self.motion_clocks.len() >= MAX_CLOCK_SLOTS {
                        return false;
                    }
                    let id = self.motion_clocks.len() as u16;
                    self.motion_clocks.push(p.clone());
                    ids.insert(key, id);
                    id
                };
                entry.clock = Some(slot);
            }
        }
        if self.channels.len() > MAX_MESH_INPUTS {
            return false;
        }
        let mut unique = BTreeMap::new();
        let mut retained = Vec::new();
        self.mesh_slots.reserve(self.channels.len());
        for input in &self.channels {
            let id = unique.entry(input.identity()).or_insert_with(|| {
                retained.push(input.clone());
                (retained.len() - 1) as u16
            });
            self.mesh_slots.push(*id);
        }
        self.channels = retained;
        true
    }

    fn bind(&mut self, layer: &Value, operator: bool) -> Result<()> {
        let from = self.channels.len();
        if operator {
            crate::curves::MeshChannel::append(layer, &mut self.channels, &mut self.sources)?;
        }
        self.ranges.push(ScheduleEntry {
            clock: None,
            inputs: from..self.channels.len(),
        });
        Ok(())
    }
    fn replay(&self, old: &[Row], prev: &Pose, pose: &Pose, next: &mut Vec<Row>) -> Option<bool> {
        if self.ranges.len() != old.len() {
            return None;
        }
        // Evaluate even clocks on empty motions. Invalid or out-of-interval
        // inputs go back to walk() so the first error retains script order.
        let mut times = [0.; MAX_CLOCK_SLOTS];
        for (t, p) in times.iter_mut().zip(&self.motion_clocks) {
            *t = p.time(pose).ok()?;
        }
        // Sample each distinct variable/range/count once per pose. The
        // bitset represents changes only, not interpolation or draw order.
        let mut dirty_inputs = [0u64; MAX_MESH_INPUTS / 64];
        for (i, ch) in self.channels.iter().enumerate() {
            if ch.changed(&prev.variables, &pose.variables).ok()? {
                dirty_inputs[i / 64] |= 1u64 << (i % 64);
            }
        }
        let mut changed = false;
        let inplace = next.len() == old.len();
        for (index, (row, entry)) in old.iter().zip(&self.ranges).enumerate() {
            let time = entry.clock.map_or(row.time, |i| times[usize::from(i)]);
            if !row.keys.span.includes(time) {
                return None;
            }
            let mesh = self.mesh_slots[entry.inputs.clone()].iter().any(|&slot| {
                let n = usize::from(slot);
                dirty_inputs[n / 64] & (1u64 << (n % 64)) != 0
            });
            let (raw, dirty) = row.update_weight(time, row.ground || mesh);
            changed |= mesh || (row.keys.indices.is_some() && dirty);
            if inplace {
                // The scratch rows were published by this immutable plan two
                // ticks ago. All selection intervals and bindings still match.
                next[index].time = time;
                next[index].raw = raw;
            } else {
                next.push(Row {
                    time,
                    raw,
                    ..row.clone()
                });
            }
        }
        Some(changed)
    }
}

/// Model addresses are compared for identity only and are never dereferenced.
/// A cache cannot outlive its immutable archive, even when cloned independently.
#[derive(Clone, Debug, Default)]
pub struct FrameCache {
    model: Option<Arc<Model>>,
    rows: Arc<Vec<Row>>,
    plan: Option<Arc<PlaybackPlan>>,
    ground: bool,
    modified: bool,
}
impl FrameCache {
    pub fn modified(&self) -> bool {
        self.modified
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    /// Exact ordered inputs to this layer's mesh combinator. A caller may
    /// reuse a validated patch only for the same immutable layer and owner.
    /// An incomplete plan is never taken as evidence that a patch is constant.
    pub fn mesh_inputs(
        &self,
        index: usize,
        layer: &Value,
        pose: &Pose,
    ) -> Option<crate::MeshInputs<'_>> {
        let mut bits = [0; 8];
        self.mesh_input_bits(index, layer, pose, &mut bits)?;
        let plan = self.plan.as_deref()?;
        let range = plan.ranges.get(index)?.inputs.clone();
        let sources = plan.sources.get(range.clone())?;
        if sources.iter().any(Option::is_none) {
            return None;
        }
        Some(crate::MeshInputs {
            channels: &plan.channels,
            sources,
            slots: plan.mesh_slots.get(range)?,
            bits,
        })
    }

    pub fn mesh_input_bits(
        &self,
        index: usize,
        layer: &Value,
        pose: &Pose,
        out: &mut [u32],
    ) -> Option<usize> {
        self.rows
            .get(index)
            .filter(|row| row.layer == identity(layer) && row.operator)?;
        let plan = self.plan.as_deref()?;
        let inputs = plan
            .mesh_slots
            .get(plan.ranges.get(index)?.inputs.clone())?;
        if inputs.is_empty() || inputs.len() > out.len() {
            return None;
        }
        for (to, &id) in out.iter_mut().zip(inputs) {
            *to = plan.channels[usize::from(id)]
                .value(&pose.variables)
                .to_bits();
        }
        Some(inputs.len())
    }
    /// Preorder keys for the pose just evaluated, not for arbitrary later poses.
    pub fn selection_stamps(
        &self,
    ) -> impl DoubleEndedIterator<Item = SelectionStamp> + ExactSizeIterator + '_ {
        self.rows.iter().map(|row| SelectionStamp {
            layer: row.layer,
            motion: row.motion,
            time: row.time.to_bits(),
        })
    }
    /// Only for a traversal of the exact pose that built this cache. The
    /// ordinary sample() method accepts arbitrary subsequent display poses.
    pub fn evaluated_selection<'a>(
        &self,
        index: usize,
        layer: &'a Value,
        motion: &Value,
    ) -> Option<IndexedSelection<'a>> {
        let row = self.rows.get(index).filter(|r| r.matches(layer, motion))?;
        Some(IndexedSelection {
            layer,
            keys: row.keys,
            time: row.time,
        })
    }

    pub fn evaluated<'a>(
        &self,
        index: usize,
        layer: &'a Value,
        motion: &Value,
    ) -> Option<Option<FrameSelection<'a>>> {
        Some(self.evaluated_selection(index, layer, motion)?.resolve())
    }
    pub fn sample<'a>(
        &self,
        index: usize,
        layer: &'a Value,
        motion: &Value,
        pose: &Pose,
        frame: f64,
    ) -> Result<Option<FrameSelection<'a>>> {
        if let Some(row) = self.rows.get(index).filter(|r| r.matches(layer, motion)) {
            let time = row.time(pose, frame)?;
            if row.keys.span.includes(time) {
                return Ok(row.keys.selection(layer, time));
            }
            return select_frame(layer, time);
        }
        select_frame(layer, parameter_frame(layer, motion, pose, frame)?)
    }
    pub fn evaluate(
        &mut self,
        model: &Arc<Model>,
        pose: &Pose,
        previous: Option<&Pose>,
        force: bool,
    ) -> Result<()> {
        let mut next = Self::default();
        next.evaluate_after(self, model, pose, previous, force)?;
        *self = next;
        Ok(())
    }
    /// Destination is the unpublished player buffer. Any error discards it,
    /// leaving the preceding cache valid for drawing or another attempt.
    pub(crate) fn evaluate_after(
        &mut self,
        prior: &Self,
        model: &Arc<Model>,
        pose: &Pose,
        previous: Option<&Pose>,
        force: bool,
    ) -> Result<()> {
        let same = prior.model.as_ref().is_some_and(|m| Arc::ptr_eq(m, model));
        let same_vars = previous.is_some_and(|p| {
            p.variables.len() == pose.variables.len()
                && p.variables
                    .iter()
                    .zip(&pose.variables)
                    .all(|((ka, a), (kb, b))| ka == kb && a.to_bits() == b.to_bits())
        });
        let force = force
            || !same
            || !previous.is_some_and(|prev| {
                prev.x == pose.x
                    && prev.y == pose.y
                    && prev.scale == pose.scale
                    && prev.rot == pose.rot
                    && prev.mesh_ratio == pose.mesh_ratio
            });
        if same_vars && !force {
            *self = prior.clone();
            self.modified = self.ground;
            return Ok(());
        }
        if Arc::get_mut(&mut self.rows).is_none() {
            // A live snapshot retains these rows. Do not copy the stale tail.
            self.rows = Arc::new(Vec::with_capacity(prior.rows.len()));
        }
        let same_plan = self
            .plan
            .as_ref()
            .zip(prior.plan.as_ref())
            .is_some_and(|(scratch, source)| Arc::ptr_eq(scratch, source));
        let fresh = Arc::make_mut(&mut self.rows);
        if !same_plan || fresh.len() != prior.rows.len() {
            fresh.clear();
            fresh.reserve(prior.rows.len());
        }
        if !force {
            if let (Some(plan), Some(prev)) = (&prior.plan, previous) {
                if let Some(changed) = plan.replay(&prior.rows, prev, pose, fresh) {
                    self.modified = changed;
                    self.ground = prior.ground;
                    self.plan = Some(plan.clone());
                    self.model = Some(model.clone());
                    return Ok(());
                }
            }
        }
        // A boundary, forced update or invalid clock requires an ordered
        // traversal. No partial replay is ever published.
        self.plan = None;
        fresh.clear();
        let mut plan = Some(PlaybackPlan::default());
        let mut clocks = MotionClocks::default();
        let (mut modified, mut ground) = (false, false);
        walk(
            model,
            pose,
            |motion| clocks.record(motion),
            |layer, owner, frame| {
                let old = prior
                    .rows
                    .get(fresh.len())
                    .filter(|row| same && row.matches(layer, owner.value));
                let parameter = match old {
                    Some(row) => row.parameter.clone(),
                    None => {
                        Parameter::read(layer, owner.value)?.map(CachedParameter::from_borrowed)
                    }
                };
                let time = match &parameter {
                    Some(p) => p.time(pose)?,
                    None => frame,
                };
                let keys = match old {
                    Some(row) if row.keys.span.includes(time) => row.keys,
                    _ => Keys::search(layer, time)?,
                };
                let changed = !old.is_some_and(|row| row.keys.indices == keys.indices);
                let corrected = keys.indices.is_some()
                    && if let Some(row) = old.filter(|_| !changed) {
                        row.ground
                    } else {
                        layer.field("groundCorrection").flag_or(false)?
                    };
                ground |= corrected;
                let operator = match old {
                    Some(row) => row.operator,
                    None => {
                        !layer.field("meshCombinator").is_null()
                            && layer.field("meshTransform").number_or(0.)? == 1.
                    }
                };
                let mesh = if let Some(prev) = previous.filter(|_| !same_vars && operator) {
                    mesh_samples_changed(layer, &prev.variables, &pose.variables)?
                } else {
                    false
                };
                let (raw, dirty) = match old.filter(|_| !changed) {
                    Some(row) => row.update_weight(time, force || corrected || mesh),
                    None => (keys.span.raw_weight(time), true),
                };
                modified |= mesh
                    || (keys.indices.is_some() && dirty)
                    || (keys.indices.is_none() && old.is_some_and(|r| r.keys.indices.is_some()));
                if let Some(p) = plan.as_mut() {
                    if fresh.len() >= 4096 || p.bind(layer, operator).is_err() {
                        plan = None;
                    }
                }
                let branch = match old {
                    Some(row) => row.branch,
                    None => layer.field("type").number_or(0.)? == 3.,
                };
                let children = if old.is_some_and(|row| !row.has_children) {
                    &[][..]
                } else {
                    layer.field("children").array()
                };
                fresh.push(Row {
                    layer: identity(layer),
                    motion: identity(owner.value),
                    keys,
                    parameter,
                    raw,
                    time,
                    branch,
                    has_children: !children.is_empty(),
                    ground: corrected,
                    operator,
                });
                // Only type-3 branches need a materialized content reference here.
                let motion = if branch {
                    keys.selection(layer, time).map(|pair| pair.a)
                } else {
                    None
                };
                Ok(Descend { children, motion })
            },
        )?;
        self.plan = plan
            .filter(|_| !clocks.overflow)
            .and_then(|mut plan| plan.seal(fresh, &clocks).then(|| Arc::new(plan)));
        self.modified = modified || fresh.len() < prior.rows.len();
        self.ground = ground;
        self.model = Some(model.clone());
        Ok(())
    }
}
impl Pose {
    pub(crate) fn sync_transform(&mut self, from: &Self) {
        self.x = from.x;
        self.y = from.y;
        self.scale = from.scale;
        self.mesh_ratio = from.mesh_ratio;
        self.rot = from.rot;
        self.grayscale = from.grayscale;
        self.color = from.color;
        self.smoothing = from.smoothing;
    }
    pub(crate) fn sync(&mut self, from: &Self) {
        self.sync_transform(from);
        crate::transition::sync_scalars(&mut self.variables, &from.variables);
    }
}

#[cfg(test)]
mod schedule_tests {
    use super::*;
    use Value as V;
    fn obj<const N: usize>(fields: [(&str, V); N]) -> V {
        V::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }
    fn address(t: i64, name: &str) -> V {
        obj([
            ("time", V::Int(t)),
            ("type", V::Int(3)),
            (
                "content",
                obj([
                    ("src", V::String("actor".into())),
                    ("icon", V::String(name.into())),
                    ("motion", obj([("timeOffset", V::Int(2))])),
                ]),
            ),
        ])
    }
    fn parameter(key: &str) -> V {
        obj([
            ("id", V::String(key.into())),
            ("rangeBegin", V::Int(0)),
            ("rangeEnd", V::Int(4)),
            ("division", V::Int(4)),
        ])
    }
    fn fixture() -> Arc<Model> {
        let frames = V::Array(vec![
            address(0, "left"),
            address(1, "right"),
            address(4, "left"),
        ]);
        let op = obj([(
            "variable",
            obj([
                ("key", V::String("mesh".into())),
                ("meshCount", V::Int(4)),
                ("rangeBegin", V::Int(0)),
                ("rangeEnd", V::Int(1)),
            ]),
        )]);
        let var = obj([
            ("frameList", frames.clone()),
            ("meshTransform", V::Int(1)),
            (
                "meshCombinator",
                obj([("combinatorList", V::Array(vec![op]))]),
            ),
            ("parameterize", V::Int(1)),
        ]);
        let base = obj([
            ("type", V::Int(3)),
            ("frameList", frames.clone()),
            ("children", V::Array(vec![var])),
        ]);
        let main = obj([
            ("parameterize", V::Int(0)),
            (
                "parameter",
                V::Array(vec![parameter("clock"), parameter("eye")]),
            ),
            ("layer", V::Array(vec![base])),
        ]);
        let leaf = obj([("frameList", frames)]);
        let left = obj([("layer", V::Array(vec![leaf.clone()]))]);
        let right = obj([
            ("layer", V::Array(vec![leaf.clone(), leaf])),
            ("parameterize", V::Int(0)),
            ("parameter", V::Array(vec![parameter("child")])),
        ]);
        let motions = obj([("main", main), ("left", left), ("right", right)]);
        Arc::new(Model {
            base_chara: "actor".into(),
            base_motion: "main".into(),
            object: obj([("actor", obj([("motion", motions)]))]),
            ..Model::default()
        })
    }

    #[test]
    fn anchor_slots_keep_first_label_and_forget_invisible_points() {
        let mut slots = AnchorSlots::default();
        let right = slots.bind("R");
        let left = slots.bind("L");
        assert_eq!(slots.bind("R"), right);
        assert!(!slots.needs("ignored"));
        assert!(slots.needs("L"));
        slots.first("ignored", [20., 1.]);
        slots.first("L", [-0., 7.]);
        assert!(!slots.needs("L"));
        slots.first("L", [5., 9.]);
        slots.mirror_x();
        assert!(slots.get(right).is_none());
        assert_eq!(
            slots.get(left).unwrap().map(f32::to_bits),
            [0., 7.].map(f32::to_bits)
        );
        let before = slots.clone();
        slots.clear();
        assert!(slots.needs("L"));
        assert_eq!(before.get(left), Some([0., 7.]));
        assert!(slots.get(left).is_none());
        assert_eq!(slots.positions.len(), 2);
    }
    #[test]
    fn alternating_buffers_match_a_new_walk_even_across_late_errors() -> Result<()> {
        let model = fixture();
        let mut last = Pose::default();
        let mut prior = FrameCache::default();
        let mut scratch = FrameCache::default();
        prior.evaluate(&model, &last, None, true)?;
        let mut hits = 0;
        for i in 0..66 {
            let mut pose = Pose::default();
            let t = (i % 22) as f32 * 0.21;
            let d = 0.01 * (i % 17) as f32;
            for (k, x) in [("clock", t), ("eye", d), ("mesh", d * 0.5), ("child", d)] {
                pose.variables.insert(k.into(), x);
            }
            if i % 11 == 3 {
                let mut bad = pose.clone();
                bad.variables.insert("eye".into(), f32::NAN);
                assert!(scratch
                    .evaluate_after(&prior, &model, &bad, Some(&last), false)
                    .is_err());
            }
            let buffer = scratch.rows.as_ptr();
            let eligible = !scratch.rows.is_empty() && Arc::strong_count(&scratch.rows) == 1;
            scratch.evaluate_after(&prior, &model, &pose, Some(&last), false)?;
            let mut control = prior.clone();
            control.plan = None;
            control.evaluate(&model, &pose, Some(&last), false)?;
            if eligible
                && buffer == scratch.rows.as_ptr()
                && Arc::ptr_eq(scratch.plan.as_ref().unwrap(), prior.plan.as_ref().unwrap())
            {
                hits += 1;
            }
            assert_eq!(scratch.modified(), control.modified());
            assert!(scratch.selection_stamps().eq(control.selection_stamps()));
            assert_eq!(scratch.rows.len(), control.rows.len());
            for (a, b) in scratch.rows.iter().zip(control.rows.iter()) {
                assert_eq!(
                    (
                        a.layer,
                        a.motion,
                        a.raw.to_bits(),
                        a.time.to_bits(),
                        a.keys.indices,
                        a.keys.span
                    ),
                    (
                        b.layer,
                        b.motion,
                        b.raw.to_bits(),
                        b.time.to_bits(),
                        b.keys.indices,
                        b.keys.span
                    )
                );
            }
            std::mem::swap(&mut scratch, &mut prior);
            last = pose;
        }
        assert!(hits > 20);
        Ok(())
    }
    #[test]
    fn replay_matches_the_walk_across_submotion_boundaries_and_rejection() -> Result<()> {
        let model = fixture();
        let mut old = Pose::default();
        let mut cache = FrameCache::default();
        cache.evaluate(&model, &old, None, true)?;
        let mut reused = 0;
        let mut rebuilt = 0;
        for (t, eye, mesh, child) in [
            (0.25, 0., 0., 0.),
            (0.25, 0., 0.25, 0.),
            (0.25, 0.8, 0.25, 0.2),
            (1., 0.8, 0.25, 0.2),
            (1.1, 0.9, 0.4, 0.7),
            (1.1, 0.9, 0.4, 1.),
            (3.9, 1., 1., 2.3),
            (4., 4., 1.1, 3.),
            (0., 0., -1., 0.),
        ] {
            let mut pose = Pose::default();
            for (k, v) in [("clock", t), ("eye", eye), ("mesh", mesh), ("child", child)] {
                pose.variables.insert(k.into(), v);
            }
            let prior = cache.clone();
            let mut full = prior.clone();
            full.plan = None;
            cache.evaluate(&model, &pose, Some(&old), false)?;
            full.evaluate(&model, &pose, Some(&old), false)?;
            assert_eq!(cache.modified(), full.modified());
            assert!(cache.selection_stamps().eq(full.selection_stamps()));
            for (a, b) in cache.rows.iter().zip(full.rows.iter()) {
                assert_eq!(
                    (a.raw.to_bits(), a.keys.indices, a.keys.span),
                    (b.raw.to_bits(), b.keys.indices, b.keys.span)
                );
            }
            if Arc::ptr_eq(cache.plan.as_ref().unwrap(), prior.plan.as_ref().unwrap()) {
                reused += 1;
            } else {
                rebuilt += 1;
            }
            assert_eq!(
                cache.rows[1].time,
                if (1.0..4.).contains(&t) {
                    child as f64
                } else {
                    2.
                }
            );
            old = pose;
        }
        assert!(reused >= 3 && rebuilt >= 3);
        let before = cache.clone();
        old.variables.insert("clock".into(), f32::NAN);
        assert!(cache
            .evaluate(&model, &old, Some(&Pose::default()), false)
            .is_err());
        assert!(Arc::ptr_eq(&cache.rows, &before.rows));
        Ok(())
    }
    #[test]
    fn plan_tables_deduplicate_exact_ranges_but_not_changed_divisions() -> Result<()> {
        let model = fixture();
        let mut cache = FrameCache::default();
        let pose = Pose::default();
        cache.evaluate(&model, &pose, None, true)?;
        let mut row = cache.rows[0].clone();
        let mut p = CachedParameter {
            name: "clock".into(),
            begin: 0.,
            end: 4.,
            division: 4.,
            discrete: false,
        };
        row.parameter = Some(p.clone());
        let mut rows = vec![row.clone(); 128];
        p.division = 8.;
        rows[1].parameter = Some(p.clone());
        p.discrete = true;
        rows[2].parameter = Some(p);
        let mut plan = PlaybackPlan::default();
        for _ in &rows {
            plan.bind(&Value::Null, false)?;
        }
        assert!(plan.seal(&rows, &MotionClocks::default()));
        assert_eq!(plan.motion_clocks.len(), 3);
        assert_eq!(plan.ranges[0].clock, plan.ranges[127].clock);
        assert_ne!(plan.ranges[0].clock, plan.ranges[1].clock);
        assert_ne!(plan.ranges[2].clock, plan.ranges[1].clock);
        let mut invalid = pose.clone();
        invalid.variables.insert("clock".into(), f32::NAN);
        assert!(plan
            .replay(&rows, &pose, &invalid, &mut Vec::new())
            .is_none());
        Ok(())
    }
    #[test]
    fn bound_patches_keep_duplicate_channels_independent_and_errors_lazy() -> Result<()> {
        let operation = |chunk| {
            obj([
                (
                    "variable",
                    obj([
                        ("key", V::String("shape".to_owned())),
                        ("rangeBegin", V::Int(0)),
                        ("rangeEnd", V::Int(1)),
                        ("meshCount", V::Int(3)),
                    ]),
                ),
                ("rawMeshList", V::ExtraChunk(chunk)),
                ("neutralIndex", V::Int(0)),
            ])
        };
        let layer = obj([
            ("meshTransform", V::Int(1)),
            (
                "meshCombinator",
                obj([(
                    "combinatorList",
                    V::Array(vec![operation(0), operation(1), operation(0)]),
                )]),
            ),
        ]);
        let chunk =
            |s: f32| -> Vec<u8> { (0..96).flat_map(|k| (k as f32 * s).to_le_bytes()).collect() };
        let motion = obj([("layer", V::Array(vec![layer]))]);
        let model = Arc::new(Model {
            base_chara: "actor".into(),
            base_motion: "idle".into(),
            object: obj([("actor", obj([("motion", obj([("idle", motion)]))]))]),
            extra_chunks: vec![chunk(0.35), chunk(-0.23)],
            ..Model::default()
        });
        let layer = base_motion(&model)
            .unwrap()
            .value
            .field("layer")
            .at(0)
            .unwrap();
        let mut cache = FrameCache::default();
        let mut pose = Pose::default();
        cache.evaluate(&model, &pose, None, true)?;
        let mut invalid = Model {
            extra_chunks: model.extra_chunks.clone(),
            ..Model::default()
        };
        invalid.extra_chunks[1][256..260].copy_from_slice(&f32::NAN.to_le_bytes());
        for t in [0., -0., 0.13, 0.5, 0.75, 1., 2., 0.5] {
            pose.variables.insert("shape".into(), t);
            let inputs = cache.mesh_inputs(0, layer, &pose).unwrap();
            assert_eq!(inputs.bits()[..3], [t.to_bits(); 3]);
            for src in [model.as_ref(), &invalid] {
                let fast = inputs.evaluate(src);
                assert_eq!(fast, crate::combined_patch(src, layer, &pose.variables));
                assert_eq!(fast.is_err(), std::ptr::eq(src, &invalid) && t > 0.5);
                if t == 0.5 {
                    let a = 32.0_f32 * 0.35;
                    assert_eq!(fast?.unwrap()[0], (a - 32.0_f32 * 0.23) + a);
                }
            }
            assert!(inputs.evaluate(&Model::default()).is_err());
        }
        assert!(cache.mesh_inputs(0, &layer.clone(), &pose).is_none());
        Ok(())
    }

    #[test]
    fn mesh_channel_dedup_keeps_operator_order() -> Result<()> {
        let op = |key: &str, n: i64| {
            obj([(
                "variable",
                obj([
                    ("key", V::String(key.into())),
                    ("meshCount", V::Int(n)),
                    ("rangeBegin", V::Int(0)),
                    ("rangeEnd", V::Int(4)),
                ]),
            )])
        };
        let v = obj([(
            "meshCombinator",
            obj([(
                "combinatorList",
                V::Array(vec![op("x", 3), op("y", 3), op("x", 4), op("x", 3)]),
            )]),
        )]);
        let mut plan = PlaybackPlan::default();
        plan.bind(&v, true)?;
        plan.bind(&v, true)?;
        let model = fixture();
        let mut cache = FrameCache::default();
        cache.evaluate(&model, &Pose::default(), None, true)?;
        let rows = vec![cache.rows[0].clone(); 2];
        assert!(plan.seal(&rows, &MotionClocks::default()));
        assert_eq!(plan.channels.len(), 3);
        assert_eq!(plan.mesh_slots, &[0, 1, 2, 0, 0, 1, 2, 0]);
        Ok(())
    }
}
