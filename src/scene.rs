// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    graphics::{mask, num, Key, Local, LocalTrack, Material, MatrixMemo, SyncNet, World},
    mesh::*,
    motion::*,
    Error, Result,
};
use std::{ops::Range, ptr};

mod points;
mod sprite;
pub(crate) use points::{evaluate as evaluate_points, PointRuns};

// Scope IDs are issued in strictly increasing order during the walk, so
// ascending set bits have exactly the same order as the enclosing masks.
#[derive(Clone, Copy, Default)]
pub(crate) struct Clips(u128);
impl Clips {
    fn push(&mut self, id: usize) {
        self.0 |= 1u128 << id;
    }
    fn pop(&mut self) -> Result<()> {
        if self.0 == 0 {
            return Err(Error::Invalid("stencil stack"));
        }
        self.0 ^= 1u128 << (127 - self.0.leading_zeros());
        Ok(())
    }
    pub fn iter(self) -> impl Iterator<Item = usize> {
        let mut bits = self.0;
        std::iter::from_fn(move || {
            if bits == 0 {
                return None;
            }
            let next = bits.trailing_zeros();
            bits &= bits - 1;
            Some(next as usize)
        })
    }
    pub fn len(self) -> usize {
        self.0.count_ones() as usize
    }
}

#[derive(Default)]
struct Workspace {
    family: Vec<Family>,
    worlds: Vec<World>,
    syncs: Vec<SyncNet>,
    ranges: Vec<Range<usize>>,
    used: Vec<bool>,
}
impl Workspace {
    // Depth-first traversal keeps exactly one live world per transform depth.
    // A submotion and its siblings can share their parent slot. Only deeper
    // descendants overwrite slots below it. Inheritance can elide a slot.
    fn descend(&mut self, parent: u16, t: World) -> u16 {
        let next = parent + 1;
        let pos = usize::from(next);
        if pos == self.worlds.len() {
            self.worlds.push(t);
        } else {
            self.worlds[pos] = t;
        }
        next
    }

    fn clear(&mut self) {
        fn reset<T>(values: &mut Vec<T>, limit: usize) {
            if values.capacity() * std::mem::size_of::<T>() > limit {
                *values = Vec::new();
            } else {
                values.clear();
            }
        }
        reset(&mut self.family, 64 << 10);
        reset(&mut self.worlds, 32 << 10);
        reset(&mut self.syncs, 64 << 10);
        reset(&mut self.ranges, 32 << 10);
        reset(&mut self.used, 8 << 10);
    }
}

pub(crate) struct Item {
    // Identity only, resolved against the model pinned by this compiler.
    // Never cast this back into a reference.
    pub image: usize,
    pub icon: Icon,
    pub transform: Affine,
    pub bounds: Bounds,
    pub depth: f64,
    pub priority: usize,
    pub patch: Option<usize>,
    pub grid: Grid,
    pub parent: Option<usize>,
    pub boundary: Option<usize>,
    pub offset: Point,
    pub material: Material,
    pub masks: Clips,
}
#[derive(Default)]
pub(crate) struct Scene {
    pub items: Vec<Item>,
    pub masks: Vec<Vec<usize>>,
    pub warps: Vec<Warp>,
    pub patches: Vec<Net>,
}
#[derive(Clone, Copy, Default)]
struct Family {
    parent: Option<usize>,
    top: Option<usize>,
    net: Option<usize>,
    combine: bool,
}
#[derive(Clone, Copy)]
struct Record {
    id: [usize; 3],
    frac: u64,
    field_masks: [u32; 2],
    local: Local,
    xz: bool,
    inherit: u32,
    kind: i32,
    combine: bool,
    reusable: bool,
    has_children: bool,
}
// Entries contain only values. The compiler pins the immutable model. Addresses
// are identity tokens for those nodes, never pointers to a particular Pose.
struct CompiledLayer {
    row: Record,
    indices: Option<(usize, usize)>,
    track: LocalTrack,
    matrix: MatrixMemo,
}
const RECORD_LIMIT: usize = 512;
#[derive(Default)]
pub(crate) struct Records {
    layers: Vec<Option<CompiledLayer>>,
    sprites: Vec<Option<sprite::Sprite>>,
    scratch: Scene,
    workspace: Workspace,
    members: Vec<Vec<usize>>,
}
const _: () = assert!(
    (std::mem::size_of::<Option<CompiledLayer>>() + std::mem::size_of::<Option<sprite::Sprite>>())
        * (RECORD_LIMIT + 1)
        * 2
        <= 2 * 1024 * 1024
);

// Store only indices in CompiledLayer. A model borrow lasts one walk and
// becomes a payload lookup only when a dynamic consumer really needs it.
#[derive(Clone, Copy)]
enum Selection<'a> {
    Ready(FrameSelection<'a>),
    Indexed(IndexedSelection<'a>),
}
impl<'a> Selection<'a> {
    fn pair(&self) -> Result<FrameSelection<'a>> {
        match self {
            Self::Ready(pair) => Ok(*pair),
            Self::Indexed(entry) => entry
                .resolve()
                .ok_or(Error::Invalid("missing sampled frame")),
        }
    }
}

struct SpriteInput<'a, 'b> {
    source: Selection<'a>,
    row: &'b Record,
}
impl<'a> SpriteInput<'a, '_> {
    fn key(&self, pair: &FrameSelection<'a>) -> Key<'a> {
        Key::with_masks(pair, self.row.field_masks)
    }
}

impl Records {
    pub(super) fn recycle(&mut self, mut scene: Scene) {
        // The final frame borrows meshes and model textures, never this walk.
        // Retain only small, empty buffers, not arbitrary peak scene memory.
        let size = scene.items.capacity() * std::mem::size_of::<Item>()
            + scene.patches.capacity() * std::mem::size_of::<Net>()
            + scene.warps.capacity() * std::mem::size_of::<Warp>()
            + scene.masks.capacity() * std::mem::size_of::<Vec<usize>>();
        if size <= 512 * 1024 {
            scene.items.clear();
            scene.patches.clear();
            scene.warps.clear();
            for mut members in scene.masks.drain(..).rev() {
                if self.members.len() < 128 && members.capacity() <= 128 {
                    members.clear();
                    self.members.push(members);
                }
            }
            self.scratch = scene;
        }
    }
    fn resolve<'a>(
        &mut self,
        k: usize,
        archive: &'a Model,
        node: &'a Value,
        source: &mut Selection<'a>,
        curves: &mut CurveCache<'a>,
    ) -> Result<Record> {
        let mut indices = None;
        if let Selection::Indexed(entry) = source {
            indices = entry.indices();
            if let Some(Some(compiled)) = self.layers.get_mut(k) {
                let row = &mut compiled.row;
                if row.id[0] == ptr::from_ref(node) as usize && compiled.indices == indices {
                    let t = entry.fraction();
                    if row.frac != t.to_bits() {
                        row.local =
                            Key::indexed_local(t, archive, curves, row.xz, &compiled.track)?;
                        row.frac = t.to_bits();
                    }
                    return Ok(*row);
                }
            }
        }
        let pair = source.pair()?;
        *source = Selection::Ready(pair);
        let pair = &pair;
        let id = [
            ptr::from_ref(node) as usize,
            ptr::from_ref(pair.a) as usize,
            ptr::from_ref(pair.b) as usize,
        ];
        let frac = pair.fraction.to_bits();
        if let Some(Some(compiled)) = self.layers.get_mut(k) {
            let row = &mut compiled.row;
            if row.id == id {
                if row.frac != frac {
                    let key = Key::with_masks(pair, row.field_masks);
                    let local = key.local(archive, curves, row.xz, &compiled.track)?;
                    row.local = local;
                    row.frac = frac;
                }
                if indices.is_some() {
                    compiled.indices = indices;
                }
                return Ok(*row);
            }
        }
        let key = Key::new(pair);
        let axis = node.field("coordinate").number_or(0.)?;
        if axis != 0. && axis != 1. {
            return Err(Error::Unsupported("layer coordinate"));
        }
        let kind = node.field("type").number_or(0.)?;
        if !matches!(kind as i32, 0 | 1 | 2 | 3 | 5 | 12) || kind.fract() != 0. || kind < 0. {
            return Err(Error::Unsupported("layer type"));
        }
        let track = key.track()?;
        let r = Record {
            id,
            frac,
            field_masks: key.masks(),
            local: key.local(archive, curves, axis == 1., &track)?,
            xz: axis == 1.,
            inherit: mask(node, "inheritMask", 0x7fc),
            kind: kind as i32,
            combine: node.field("meshCombine").flag_or(false)?,
            reusable: key.cacheable(),
            has_children: !node.field("children").array().is_empty(),
        };
        if k < RECORD_LIMIT && r.reusable {
            if self.layers.len() <= k {
                self.layers.resize_with(k + 1, || None);
            }
            self.layers[k] = Some(CompiledLayer {
                row: r,
                indices,
                track,
                matrix: MatrixMemo::default(),
            });
        }
        Ok(r)
    }
}
struct Scope<'a> {
    order: &'a [Value],
    first_range: usize,
    first_label: usize,
    first_ref: usize,
    base: usize,
    tint: [f32; 4],
}
#[derive(Clone, Copy)]
struct Context<'a> {
    motion: MotionRef<'a>,
    parent: Option<usize>,
    world: u16,
    time: f64,
    depth: u16,
}
enum Visit<'a> {
    Motion(Context<'a>, [f32; 4]),
    Nodes(Context<'a>, &'a [Value]),
    OwnEnd(&'a Value, usize, usize),
    ClipEnd,
    MotionEnd,
    PointEnd(usize, usize),
}
struct Build<'a, 'b> {
    model: &'a Model,
    pose: &'b Pose,
    cache: Option<&'b FrameCache>,
    records: &'b mut Records,
    scene: Scene,
    painting: bool,
    evaluated: bool,
    points: Option<&'b mut dyn TargetPoints>,
    runs: Option<&'b mut PointRuns>,
    barriers: usize,
    curves: CurveCache<'a>,
    workspace: Workspace,
    labels: Vec<(&'a Value, Range<usize>)>,
    refs: Vec<(usize, &'a [Value])>,
    stack: Vec<Visit<'a>>,
    scopes: Vec<Scope<'a>>,
    clips: Clips,
    visits: usize,
    mask_members: usize,
}
impl<'a, 'b> Build<'a, 'b> {
    fn new(
        model: &'a Model,
        pose: &'b Pose,
        cache: Option<&'b FrameCache>,
        records: &'b mut Records,
        points: Option<&'b mut dyn TargetPoints>,
    ) -> Self {
        Self {
            model,
            pose,
            cache,
            scene: std::mem::take(&mut records.scratch),
            workspace: std::mem::take(&mut records.workspace),
            records,
            painting: points.is_none(),
            evaluated: false,
            points,
            runs: None,
            barriers: 0,
            curves: CurveCache::default(),
            labels: vec![],
            refs: vec![],
            stack: Vec::with_capacity(32),
            scopes: vec![],
            clips: Clips::default(),
            visits: 0,
            mask_members: 0,
        }
    }
    fn walk(&mut self) -> Result<()> {
        let main = self.model.primary_archive();
        let motion = find_motion(self.model, None, &main.base_chara, &main.base_motion)
            .ok_or(Error::Invalid("base motion unavailable"))?;
        self.workspace.worlds.push(World::default());
        self.stack.push(Visit::Motion(
            Context {
                motion,
                parent: None,
                world: 0,
                time: 0.,
                depth: 0,
            },
            self.pose.color,
        ));
        while let Some(todo) = self.stack.pop() {
            match todo {
                Visit::Motion(mut ctx, tint) => {
                    let def = ctx.motion.value;
                    let nodes = def.field("layer").as_array()?;
                    ctx.time = parameter_frame(def, def, self.pose, ctx.time)?;
                    let mut order: &[Value] = &[];
                    if self.painting {
                        let priority = def.field("priority").array();
                        let mut lo = 0;
                        let mut hi = priority.len();
                        while lo < hi {
                            let mid = lo + (hi - lo) / 2;
                            if ctx.time < priority[mid].field("time").number_or(0.)? {
                                hi = mid
                            } else {
                                lo = mid + 1
                            }
                        }
                        if lo > 0 {
                            let a = priority[lo - 1].field("content").array();
                            if a.len() > 65536 {
                                return Err(Error::Limit("motion priority"));
                            }
                            if !a
                                .iter()
                                .rev()
                                .enumerate()
                                .all(|(i, v)| matches!(v,Value::Int(n)if *n==i as i64))
                            {
                                order = a;
                            }
                        }
                    }
                    self.scopes.push(Scope {
                        order,
                        first_range: self.workspace.ranges.len(),
                        first_label: self.labels.len(),
                        first_ref: self.refs.len(),
                        base: self.scene.items.len(),
                        tint,
                    });
                    self.stack.push(Visit::MotionEnd);
                    self.stack.push(Visit::Nodes(ctx, nodes));
                }
                Visit::MotionEnd => self.end_motion()?,
                Visit::PointEnd(start, barriers) => self.finish_branch(start, barriers),
                Visit::Nodes(ctx, nodes) => {
                    if let Some((node, more)) = nodes.split_first() {
                        if !more.is_empty() {
                            self.stack.push(Visit::Nodes(ctx, more));
                        }
                        if self.runs.is_none() || !self.point_branch(ctx) {
                            self.node(ctx, node)?;
                        }
                    }
                }
                Visit::OwnEnd(label, lo, idx) => {
                    let scope = self
                        .scopes
                        .last_mut()
                        .ok_or(Error::Invalid("motion stack"))?;
                    let hi = self.scene.items.len();
                    if self.painting && lo != hi {
                        self.labels.push((label, lo..hi));
                    }
                    if !scope.order.is_empty() {
                        self.workspace.ranges[idx].end = hi;
                    }
                }
                Visit::ClipEnd => {
                    self.clips.pop()?;
                }
            }
        }
        self.workspace.clear();
        self.records.workspace = std::mem::take(&mut self.workspace);
        Ok(())
    }
    fn end_motion(&mut self) -> Result<()> {
        let scope = self.scopes.pop().ok_or(Error::Invalid("unknown motion"))?;
        let ranges = &self.workspace.ranges[scope.first_range..];
        if !scope.order.is_empty() {
            if ranges.len() != scope.order.len() {
                return Err(Error::Invalid("priority count"));
            }
            let used = &mut self.workspace.used;
            used.clear();
            used.resize(ranges.len(), false);
            let mut rank = scope.base;
            for index in scope.order.iter().rev() {
                let Value::Int(n) = index else {
                    return Err(Error::Invalid("priority type"));
                };
                let i = *n as usize;
                if i >= used.len() || used[i] {
                    return Err(Error::Invalid("priority index"));
                }
                used[i] = true;
                let r = &ranges[i];
                for item in &mut self.scene.items[r.clone()] {
                    item.priority = rank
                        + item
                            .priority
                            .checked_sub(r.start)
                            .ok_or(Error::Invalid("layer priority"))?;
                }
                rank += r.len();
            }
        }
        self.workspace.ranges.truncate(scope.first_range);
        if self.refs.len() == scope.first_ref {
            self.labels.truncate(scope.first_label);
            return Ok(());
        }
        let mut labels: Vec<_> = self
            .labels
            .drain(scope.first_label..)
            .map(|(v, range)| (v.field("label").text(), range))
            .collect();
        labels.sort_unstable_by_key(|s| s.0);
        for (id, names) in self.refs.drain(scope.first_ref..) {
            let members = &mut self.scene.masks[id];
            for name in names {
                let label = name.text();
                let first = labels.partition_point(|s| s.0 < label);
                for (_, range) in labels[first..].iter().take_while(|s| s.0 == label) {
                    self.mask_members += range.len();
                    if self.mask_members > 65536 {
                        return Err(Error::Limit("mask member budget"));
                    }
                    members.extend(range.clone());
                }
            }
            members.sort_unstable();
            members.dedup();
        }
        Ok(())
    }
    fn node(&mut self, ctx: Context<'a>, node: &'a Value) -> Result<()> {
        let i = self.visits;
        self.visits += 1;
        if ctx.depth > 96 || self.visits > 65536 {
            return Err(Error::Limit("motion expansion"));
        }
        let archive = ctx.motion.archive;
        let sc = self
            .scopes
            .last_mut()
            .ok_or(Error::Invalid("missing motion"))?;
        let si = self.workspace.ranges.len();
        let lo = self.scene.items.len();
        if !sc.order.is_empty() {
            self.workspace.ranges.push(lo..lo)
        }
        let tint = sc.tint;
        let source = if let Some(samples) = self.cache {
            if let Some(entry) = self
                .evaluated
                .then(|| samples.evaluated_selection(i, node, ctx.motion.value))
                .flatten()
            {
                entry.indices().map(|_| Selection::Indexed(entry))
            } else {
                samples
                    .sample(i, node, ctx.motion.value, self.pose, ctx.time)?
                    .map(Selection::Ready)
            }
        } else {
            select_frame(
                node,
                parameter_frame(node, ctx.motion.value, self.pose, ctx.time)?,
            )?
            .map(Selection::Ready)
        };
        let Some(mut source) = source else {
            let children = node.field("children").array();
            if !children.is_empty() {
                self.stack.push(Visit::Nodes(
                    Context {
                        depth: ctx.depth + 1,
                        ..ctx
                    },
                    children,
                ));
            }
            return Ok(());
        };
        let r = self
            .records
            .resolve(i, archive, node, &mut source, &mut self.curves)?;
        let children = if r.has_children {
            node.field("children").array()
        } else {
            &[]
        };
        // These layers can emit points, cross into a different motion or
        // participate in a curve budget even when no sprite is drawn.
        if self.runs.is_some() && (matches!(r.kind, 1 | 3 | 5) || !r.reusable) {
            self.barriers += 1;
        }
        let mut local = r.local;
        let parent_world = &self.workspace.worlds[usize::from(ctx.world)];
        if let Some(sync) = parent_world.sync {
            self.workspace.syncs[sync].attach(parent_world.xz, r.inherit, &mut local)?;
        }
        // Curve-bearing rows retain the original dynamic sampler. A previous
        // occupancy at the same ordinal must not leak its transform order.
        let memo = if r.reusable {
            self.records
                .layers
                .get_mut(i)
                .and_then(Option::as_mut)
                .map(|v| &mut v.matrix)
        } else {
            None
        };
        let mut t = parent_world.child(node, r.inherit, r.xz, local, memo)?;

        let inherited = ctx.parent.and_then(|n| self.workspace.family[n].top);
        let mut family = Family {
            parent: ctx.parent,
            top: inherited,
            net: None,
            combine: r.combine,
        };
        let rigid = inherited.is_some() && r.inherit & 0x0200_0000 == 0;
        if let Some(points) = self.points.as_mut() {
            if matches!(r.kind, 1 | 5) && node.field("shape").number_or(0.)? == 0. {
                let label = node.field("label").text();
                if !label.is_empty() {
                    if points.needs(label) {
                        let p =
                            warp_point(Point::new(t.mat.x, t.mat.y), &self.scene.warps, inherited)?;
                        points.first(label, [p.x as f32, p.y as f32]);
                    } else {
                        // Ignoring an unbound coordinate must not hide an invalid warp.
                        validate_warp_path(&self.scene.warps, inherited)?;
                    }
                }
            }
        }
        let stencil = self.painting && r.kind == 12 && t.alpha > 0;
        if stencil {
            let refs = node.field("stencilCompositeMaskLayerList").as_array()?;
            if source.pair()?.a.field("src").text() != "blank"
                || node.field("stencilType").number_or(0.)? != 5.
            {
                return Err(Error::Unsupported("stencil operation"));
            }
            let id = self.scene.masks.len();
            if id >= 128 {
                return Err(Error::Limit("stencil count"));
            }
            self.scene
                .masks
                .push(self.records.members.pop().unwrap_or_default());
            self.clips.push(id);
            self.refs.push((id, refs));
        }
        if matches!(r.kind, 0 | 12) && (t.alpha > 0 || self.points.is_some()) {
            self.sprite(
                i,
                archive,
                node,
                &SpriteInput { source, row: &r },
                &mut t,
                &mut family,
                rigid,
                tint,
            )?;
        }
        if rigid && family.net.is_none() {
            let top = self.scene.warps.len();
            self.scene.warps.push(Warp {
                rest: t.mat,
                bounds: Bounds::default(),
                net: [Point::default(); 16],
                division: 0,
                parent: inherited,
                rigid: true,
                active: false,
            });
            family.top = Some(top);
        }
        if stencil {
            self.stack.push(Visit::ClipEnd)
        }
        let sub = r.kind == 3;
        if !children.is_empty() || sub {
            let child = Context {
                parent: Some(self.workspace.family.len()),
                world: if r.inherit & 0x0040_0000 != 0 {
                    ctx.world
                } else {
                    self.workspace.descend(ctx.world, t)
                },
                depth: ctx.depth + 1,
                ..ctx
            };
            self.workspace.family.push(family);
            if !children.is_empty() {
                self.stack.push(Visit::Nodes(child, children));
            }
            if sub {
                self.stack.push(Visit::OwnEnd(node, lo, si));
                let (motion, time) = submotion(self.model, archive, source.pair()?.a)?;
                self.stack.push(Visit::Motion(
                    Context {
                        motion,
                        time,
                        ..child
                    },
                    if r.inherit & 0x200 != 0 {
                        tint
                    } else {
                        [128., 128., 128., 255.]
                    },
                ));
                return Ok(());
            }
        }
        if self.painting && lo != self.scene.items.len() {
            let sc = self
                .scopes
                .last_mut()
                .ok_or(Error::Invalid("motion scope"))?;
            self.labels.push((node, lo..self.scene.items.len()));
            if !sc.order.is_empty() {
                self.workspace.ranges[si].end = self.scene.items.len();
            }
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    fn sprite(
        &mut self,
        index: usize,
        archive: &'a Model,
        node: &'a Value,
        input: &SpriteInput<'a, '_>,
        t: &mut World,
        family: &mut Family,
        rigid: bool,
        tint: [f32; 4],
    ) -> Result<()> {
        let slot = self.records.sprite(index, node, archive, input)?;
        let mode = slot.mode;
        let flags = slot.flags;
        let sync = mode == 1. && flags & 1 != 0;
        let xy = !t.xz && mode == 1. && flags & 8 != 0;
        if (!self.painting || t.alpha == 0) && !sync && !xy {
            return Ok(());
        }
        if self.runs.is_some() {
            // A synchronizing or planar warp can depend on variables outside
            // the selected interval. It is never certified by time alone.
            self.barriers += 1;
        }
        if t.in_xz && mode != 0. && mode != 1. {
            return Err(Error::Unsupported("XZ mesh mode"));
        }
        let mut patch = slot.patch(
            archive,
            node,
            input,
            self.pose,
            index,
            self.cache,
            &mut self.curves,
        )?;
        if self.points.is_some()
            && self.painting
            && t.alpha == 0
            && sync
            && patch.is_some()
            && !node.field("children").array().is_empty()
        {
            // An invisible synchronizer can affect anchors but is not part
            // of the painting walk. Do not share its descendants.
            return Err(Error::Unsupported("independent hidden synchronizer"));
        }
        let (bounds, icon) = slot.asset(self.model, archive, input, patch.is_some())?;
        let mut parent = family.top;
        if let Some(net) = &mut patch {
            if sync {
                t.sync = Some(self.workspace.syncs.len());
                self.workspace.syncs.push(SyncNet::new(net, bounds, flags));
            }
            if xy && t.alpha > 0 {
                family.net = Some(self.scene.patches.len());
                self.scene.patches.push(*net);
                if family.combine {
                    let mut cursor = family.parent;
                    let identity = [0f32, 1. / 3., 2. / 3., 1.];
                    while let Some(index) = cursor {
                        let ancestor = self.workspace.family[index];
                        if let Some(i) = ancestor.net {
                            if parent == ancestor.top {
                                parent = parent.and_then(|n| self.scene.warps[n].parent);
                            }
                            let a = &self.scene.patches[i];
                            for (i, p) in net.iter_mut().enumerate() {
                                p.x = ((a[i].x as f32 + p.x as f32) - identity[i % 4]) as f64;
                                p.y = ((a[i].y as f32 + p.y as f32) - identity[i / 4]) as f64;
                                if !p.finite() {
                                    return Err(Error::Invalid("non-finite parent combination"));
                                }
                            }
                        }
                        if !ancestor.combine {
                            break;
                        }
                        cursor = ancestor.parent;
                    }
                }
                let placed = net.map(|p| {
                    let q = bounds.local(p);
                    t.mat.apply(q.x, q.y)
                });
                family.top = Some(self.scene.warps.len());
                self.scene.warps.push(Warp {
                    rest: t.mat,
                    bounds,
                    net: placed,
                    division: slot.division(node)?,
                    parent,
                    rigid,
                    active: true,
                });
            }
        }
        let Some((image, icon)) = icon else {
            return Ok(());
        };
        if t.alpha == 0 || !self.painting {
            return Ok(());
        }
        if self.scene.items.len() >= 4096 {
            return Err(Error::Limit("E-mote drawable count"));
        }
        let own = if mode == 1. {
            patch.map(|n| {
                if !family.combine {
                    if let Some(k) = family.net {
                        return k;
                    }
                }
                let k = self.scene.patches.len();
                self.scene.patches.push(n);
                k
            })
        } else {
            None
        };
        let links = &self.scene.warps;
        let mut owner = parent;
        while let Some(i) = owner {
            if links[i].active {
                break;
            }
            owner = links[i].parent;
        }
        let grid = if own.is_some() || owner.is_some() {
            Grid::divide(
                icon.width,
                icon.height,
                slot.division(node)?,
                self.pose.mesh_ratio,
                if mode != 0. {
                    None
                } else {
                    owner.map(|i| &links[i])
                },
            )?
        } else {
            Grid::QUAD
        };
        let mut boundary = parent;
        if !rigid {
            while let Some(i) = boundary {
                boundary = links[i].parent;
                if links[i].rigid {
                    break;
                }
            }
        }
        let mut offset = Point::default();
        if boundary.is_some() {
            let mut anchor = Point::new(t.mat.x, t.mat.y);
            let mut at = parent;
            while at != boundary {
                let i = at.ok_or(Error::Invalid("rigid parent"))?;
                anchor = links[i].map(anchor)?;
                at = links[i].parent;
            }
            let target = warp_point(anchor, links, boundary)?;
            offset = Point::new(target.x - anchor.x, target.y - anchor.y)
        }
        let material = slot.material(
            input,
            archive,
            &mut self.curves,
            tint,
            t.alpha,
            self.pose.grayscale,
        )?;
        self.scene.items.push(Item {
            image,
            icon,
            transform: t.mat,
            bounds,
            depth: t.z,
            priority: self.scene.items.len(),
            patch: own,
            grid,
            parent,
            boundary,
            offset,
            material,
            masks: self.clips,
        });
        Ok(())
    }
}
fn blank(name: &str) -> Result<Bounds> {
    let mut numbers = name.split(':');
    let mut parse = || {
        numbers
            .next()
            .and_then(|s| s.parse::<i32>().ok())
            .ok_or(Error::Invalid("blank image bounds"))
    };
    let (w, h, x, y) = (parse()?, parse()?, parse()?, parse()?);
    if w <= 0 || h <= 0 || numbers.next().is_some() {
        return Err(Error::Invalid("empty blank image"));
    }
    Ok(Bounds {
        w: w as f64,
        h: h as f64,
        ox: x as f64,
        oy: y as f64,
    })
}
pub(crate) fn collect(
    model: &Model,
    pose: &Pose,
    cache: Option<&FrameCache>,
    records: &mut Records,
) -> Result<Scene> {
    let mut b = Build::new(model, pose, cache, records, None);
    b.walk()?;
    Ok(b.scene)
}
/// Standalone point queries return all labels. The embedded player only
/// retains positions referenced by its immutable physics bindings.
pub(crate) trait TargetPoints {
    fn clear(&mut self);
    fn needs(&self, label: &str) -> bool;
    fn first(&mut self, label: &str, p: [f32; 2]);
    fn mirror_x(&mut self);
}
impl TargetPoints for Points {
    fn needs(&self, label: &str) -> bool {
        !self.contains_key(label)
    }
    fn clear(&mut self) {
        Points::clear(self);
    }
    fn first(&mut self, label: &str, p: [f32; 2]) {
        self.insert(label.into(), p);
    }
    fn mirror_x(&mut self) {
        for p in self.values_mut() {
            p[0] = -p[0];
        }
    }
}
impl TargetPoints for AnchorSlots {
    fn needs(&self, label: &str) -> bool {
        AnchorSlots::needs(self, label)
    }
    fn clear(&mut self) {
        AnchorSlots::clear(self);
    }
    fn first(&mut self, label: &str, p: [f32; 2]) {
        AnchorSlots::first(self, label, p);
    }
    fn mirror_x(&mut self) {
        AnchorSlots::mirror_x(self);
    }
}
fn anchors(
    model: &Model,
    pose: &Pose,
    cache: Option<&FrameCache>,
    records: &mut Records,
    runs: Option<&mut PointRuns>,
    targets: &mut dyn TargetPoints,
) -> Result<()> {
    let mut b = Build::new(model, pose, cache, records, Some(targets));
    b.runs = runs;
    b.walk()?;
    b.records.recycle(b.scene);
    finish_points(model, targets)
}

/// The fused walk and the point-only walk must agree on anchor order.
pub(crate) fn sampled_into(
    model: &Model,
    pose: &Pose,
    samples: &FrameCache,
    records: &mut Records,
    targets: &mut dyn TargetPoints,
) -> Result<Scene> {
    let mut b = Build::new(model, pose, Some(samples), records, Some(targets));
    b.painting = true;
    b.evaluated = true;
    b.walk()?;
    let scene = b.scene;
    finish_points(model, targets)?;
    Ok(scene)
}
fn finish_points(model: &Model, points: &mut dyn TargetPoints) -> Result<()> {
    if model
        .primary_archive()
        .metadata
        .field("mirror")
        .flag_or(false)?
    {
        points.mirror_x();
    }
    Ok(())
}

pub fn point_shapes(model: &Model, pose: &Pose) -> Result<Points> {
    let mut out = Points::new();
    anchors(model, pose, None, &mut Records::default(), None, &mut out)?;
    Ok(out)
}
pub fn cached_points(model: &Model, pose: &Pose, samples: &FrameCache) -> Result<Points> {
    let mut out = Points::new();
    anchors(
        model,
        pose,
        Some(samples),
        &mut Records::default(),
        None,
        &mut out,
    )?;
    Ok(out)
}

#[test]
fn non_contiguous_nested_stencil_ids_are_popped_in_scope_order() {
    let mut stack = Clips::default();
    for slot in [0, 1, 23, 64, 65, 126, 127] {
        stack.push(slot);
    }
    let saved = stack;
    for _ in 0..3 {
        stack.pop().unwrap();
    }
    assert_eq!(stack.iter().collect::<Vec<_>>(), [0, 1, 23, 64]);
    assert_eq!(
        saved.iter().collect::<Vec<_>>(),
        [0, 1, 23, 64, 65, 126, 127]
    );
    assert_eq!(saved.len(), 7);
    while stack.len() != 0 {
        stack.pop().unwrap();
    }
    assert!(stack.pop().is_err());
}
