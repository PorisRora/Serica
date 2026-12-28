// SPDX-License-Identifier: GPL-3.0-or-later
//! A plan borrows one immutable model and the compiler's current scratch space.
//! Mutating the compiler is impossible while a consumer still borrows a plan.
pub use crate::graphics::Material;
pub use crate::scene::{cached_points, point_shapes};
use crate::{mesh::*, scene, Error, Model, Pose, Result};
use serica_motion::{FrameCache, Texture};
use std::{ptr, sync::Arc};
mod coverage;
use coverage::coverage;
const MAX_CANVAS: u32 = 8192;
const COVER_LIMIT: u64 = 128 * 1024 * 1024;
const BYTE_LIMIT: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Filter {
    Mosaic {
        cell: f32,
        phase: [f32; 2],
        corner: Option<[bool; 2]>,
    },
    Blur {
        index: usize,
        vertical: bool,
    },
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pass {
    pub rect: [u32; 4],
    pub filter: Filter,
}
pub(crate) const KERNELS: [(u32, [f32; 3], [f32; 4]); 5] = [
    (1, [0.5, 0., 0.], [0., 0.5, 0., 0.]),
    (2, [1.2, 0., 0.], [0.375, 0.3125, 0., 0.]),
    (2, [1.2857143, 0., 0.], [0.32258064, 0.33870968, 0., 0.]),
    (
        4,
        [1.3846154, 3.2307692, 0.],
        [0.22702703, 0.31621623, 0.07027027, 0.],
    ),
    (
        6,
        [1.4210526, 3.3157895, 5.2105265],
        [0.18571429, 0.2887013, 0.10363636, 0.014805195],
    ),
];
fn passes(mesh: &mut Mesh, w: u32, h: u32, budget: &mut usize) -> Result<()> {
    mesh.effects.clear();
    if mesh.material.mode < 268 {
        return Ok(());
    }
    let mut b = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for p in &mesh.positions {
        let (x, y) = (p.x as f32, p.y as f32);
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    if b[0] >= b[2]
        || b[1] >= b[3]
        || b[2] <= 0.
        || b[3] <= 0.
        || b[0] >= w as f32
        || b[1] >= h as f32
    {
        return Ok(());
    }
    let rect = |a: [f32; 4]| {
        let eps = 1. / 8192.;
        [
            (a[0] + eps).floor() as u32,
            (a[1] + eps).floor() as u32,
            (a[2] - eps).ceil() as u32,
            (a[3] - eps).ceil() as u32,
        ]
    };
    let mut append = |mut r: [u32; 4], f| -> Result<()> {
        r[2] = r[2].min(w);
        r[3] = r[3].min(h);
        if r[0] < r[2] && r[1] < r[3] {
            *budget = budget.checked_sub(1).ok_or(Error::Limit("filter count"))?;
            mesh.effects.push(Pass { rect: r, filter: f })
        }
        Ok(())
    };
    let param = mesh.material.parameter;
    if mesh.material.mode == 268 {
        let cell = if param < 0. {
            -param
        } else {
            (w.min(h) as f32 / param.max(1.)).ceil()
        };
        let a = std::array::from_fn(|i| {
            if i < 2 {
                (b[i] / cell).floor() * cell
            } else {
                (b[i] / cell).ceil() * cell
            }
        });
        if !a.iter().all(|f| f.is_finite()) {
            return Err(Error::Invalid("mosaic bounds"));
        }
        let r = rect(a);
        let offsets: [f32; 2] =
            std::array::from_fn(|i| r[i] as f32 - b[i] - if b[i] < 0. { param } else { 0. });
        let phase = if param == 0. {
            [0.; 2]
        } else {
            offsets.map(|v| v / param)
        };
        if !phase.iter().all(|f| f.is_finite()) {
            return Err(Error::Invalid("mosaic phase"));
        }
        let corner = (param == 0.)
            .then(|| offsets.map(|v| v != 0. && v.is_sign_negative() == param.is_sign_negative()));
        return append(
            r,
            Filter::Mosaic {
                cell,
                phase,
                corner,
            },
        );
    }
    let radius = w.min(h) as f32 * param + 0.5;
    if radius > 18432. {
        return Err(Error::Limit("blur radius"));
    }
    let mut remain = radius as usize;
    let steps = [1usize, 2, 3, 6, 9];
    while remain > 0 {
        let i = steps.partition_point(|k| *k <= remain) - 1;
        let pad = KERNELS[i].0 as f32;
        append(
            rect([b[0] - pad, b[1], b[2] + pad, b[3]]),
            Filter::Blur {
                index: i,
                vertical: false,
            },
        )?;
        append(
            rect([b[0], b[1] - pad, b[2], b[3] + pad]),
            Filter::Blur {
                index: i,
                vertical: true,
            },
        )?;
        remain -= steps[i];
    }
    Ok(())
}
#[derive(Debug)]
pub struct Mesh {
    pub atlas: usize,
    pub tile: [u32; 4],
    pub topology: Arc<Topology>,
    pub positions: Vec<Point>,
    pub masks: Vec<usize>,
    pub material: Material,
    pub effects: Vec<Pass>,
    pub coverage: u64,
}
impl Mesh {
    pub fn groupable(&self, other: &Self) -> bool {
        self.atlas == other.atlas
            && self.material == other.material
            && self.material.corners.is_none()
            && self.material.mode < 268
            && self.masks == other.masks
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    BeginMask(usize),
    Mask(usize, usize),
    EndMask(usize),
    Color(usize),
}
impl Op {
    pub fn mesh(self) -> Option<usize> {
        match self {
            Op::Mask(_, n) | Op::Color(n) => Some(n),
            _ => None,
        }
    }
}
/// Immutable view of a validated frame. The consumer may inspect or borrow
/// its fields, but cannot replace its geometry independently from the model.
pub struct Frame<'a>(FrameView<'a>);
impl<'a> std::ops::Deref for Frame<'a> {
    type Target = FrameView<'a>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
pub struct FrameView<'a> {
    pub width: u32,
    pub height: u32,
    pub clear: [u8; 4],
    pub smooth: bool,
    pub atlases: Vec<&'a Texture>,
    pub meshes: &'a [Mesh],
    pub ops: &'a [Op],
    pub mask_count: usize,
    pub coverage_work: u64,
    pub(crate) model: &'a Arc<Model>,
}
impl Frame<'_> {
    pub fn model(&self) -> &Arc<Model> {
        self.model
    }
    /// Returns only a consecutive run. A mask boundary, changed blend or effect
    /// must split the run even if the next draw uses the same atlas.
    pub fn run_end(&self, first: usize) -> usize {
        let Some(Op::Color(i)) = self.ops.get(first) else {
            return (first + 1).min(self.ops.len());
        };
        let base = &self.meshes[*i];
        let mut next = first + 1;
        while let Some(Op::Color(n)) = self.ops.get(next) {
            if !base.groupable(&self.meshes[*n]) {
                break;
            }
            next += 1;
        }
        next
    }
}
pub(crate) fn edge(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}
/// Cache a single exact image roster. Entries reference the compiler's
/// immutable model by archive number and source key. No pointer is followed
/// after the originating borrow. Mesh order and material remain per-frame.
#[derive(Default)]
struct AtlasOrder {
    source: Vec<(usize, String)>,
    images: Vec<usize>,
    indices: Vec<usize>,
    sorted: Vec<usize>,
    slots: Vec<usize>,
}
impl AtlasOrder {
    fn resolve<'a>(&mut self, model: &'a Model, items: &[scene::Item]) -> Result<Vec<&'a Texture>> {
        if !items.is_empty()
            && self.images.len() == items.len()
            && self.images.iter().zip(items).all(|(a, b)| *a == b.image)
        {
            let mut atlas = Vec::with_capacity(self.source.len());
            for (owner, key) in &self.source {
                let archive = if model.archives.is_empty() {
                    model
                } else {
                    &model.archives[*owner]
                };
                let entry = archive
                    .sources
                    .get(key)
                    .ok_or(Error::Invalid("detached atlas"))?;
                atlas.push(&entry.texture);
            }
            return Ok(atlas);
        }
        // Clear the validity marker first. A failed lookup cannot authorize
        // stale entries, including when the next frame contains no sprites.
        self.images.clear();
        self.indices.clear();
        self.source.clear();
        self.sorted.clear();
        self.sorted.extend(items.iter().map(|it| it.image));
        self.sorted.sort_unstable();
        self.sorted.dedup();
        if self.sorted.len() > 4096 {
            return Err(Error::Limit("texture count"));
        }
        self.slots.clear();
        self.slots.resize(self.sorted.len(), usize::MAX);
        let mut atlas = Vec::with_capacity(self.sorted.len());
        let mut reusable = self.sorted.len() <= 128;
        let mut visit = |owner: usize, archive: &'a Model| -> Result<()> {
            for (name, item) in &archive.sources {
                if let Ok(k) = self
                    .sorted
                    .binary_search(&(ptr::from_ref(&item.texture) as usize))
                {
                    if self.slots[k] != usize::MAX {
                        continue;
                    }
                    item.texture.rgba_bytes()?;
                    self.slots[k] = atlas.len();
                    atlas.push(&item.texture);
                    reusable &= name.len() <= 256;
                    if reusable {
                        self.source.push((owner, name.clone()));
                    }
                }
            }
            Ok(())
        };
        if model.archives.is_empty() {
            visit(0, model)?;
        } else {
            for (i, a) in model.archives.iter().enumerate() {
                visit(i, a)?;
            }
        }
        if atlas.len() != self.sorted.len() {
            return Err(Error::Invalid("detached atlas"));
        }
        for it in items {
            let slot = self
                .sorted
                .binary_search(&it.image)
                .map_err(|_| Error::Invalid("lost atlas"))?;
            self.indices.push(self.slots[slot]);
        }
        if reusable {
            self.images.extend(items.iter().map(|it| it.image));
        } else {
            self.source.clear();
        }
        Ok(atlas)
    }
}
pub struct Compiler {
    atlas_order: AtlasOrder,
    mask_states: Vec<u8>,
    model: Arc<Model>,
    grid: GridCompiler,
    records: scene::Records,
    point_runs: scene::PointRuns,
    meshes: Vec<Mesh>,
    ops: Vec<Op>,
    order: Vec<usize>,
}
impl Compiler {
    pub fn new(model: Arc<Model>) -> Self {
        Self {
            model,
            grid: GridCompiler::default(),
            atlas_order: AtlasOrder::default(),
            mask_states: Vec::new(),
            records: scene::Records::default(),
            point_runs: scene::PointRuns::default(),
            meshes: vec![],
            ops: vec![],
            order: vec![],
        }
    }
    pub fn model(&self) -> &Arc<Model> {
        &self.model
    }
    pub(crate) fn points_into(
        &mut self,
        model: &Model,
        pose: &Pose,
        samples: &FrameCache,
        candidate: Option<&mut Option<scene::Scene>>,
        points: &mut dyn scene::TargetPoints,
    ) -> Result<()> {
        if !ptr::eq(model, &*self.model) {
            return Err(Error::Invalid("actor model changed during progress"));
        }
        if let Some(out) = candidate {
            // A bad texture, material or stencil is a draw error, not a
            // simulation error. Validate anchors independently on that path.
            if let Ok(scene) = scene::sampled_into(model, pose, samples, &mut self.records, points)
            {
                *out = Some(scene);
                return Ok(());
            }
            points.clear();
        }
        scene::evaluate_points(
            model,
            pose,
            samples,
            &mut self.records,
            &mut self.point_runs,
            points,
        )
    }
    pub fn retained_grid_bytes(&self) -> usize {
        self.grid.retained_bytes()
    }
    pub fn frame<'a>(&'a mut self, pose: &Pose, w: u32, h: u32) -> Result<Frame<'a>> {
        self.compile(pose, w, h, None, None)
    }
    pub(crate) fn compile<'a>(
        &'a mut self,
        pose: &Pose,
        w: u32,
        h: u32,
        cache: Option<&FrameCache>,
        staged: Option<scene::Scene>,
    ) -> Result<Frame<'a>> {
        if w == 0
            || h == 0
            || w > MAX_CANVAS
            || h > MAX_CANVAS
            || !pose
                .color
                .iter()
                .chain(pose.variables.values())
                .all(|v| v.is_finite())
            || ![
                pose.x,
                pose.y,
                pose.scale,
                pose.rot,
                pose.grayscale,
                pose.mesh_ratio,
            ]
            .iter()
            .all(|v| v.is_finite())
        {
            return Err(Error::Invalid("frame dimensions or pose"));
        }
        let primary = self.model.primary_archive();
        let scene = match staged {
            Some(s) => s,
            None => scene::collect(&self.model, pose, cache, &mut self.records)?,
        };
        let count = scene.items.len();
        let mut budget = BYTE_LIMIT;
        let mut charge = |bytes: usize| -> Result<()> {
            budget = budget.checked_sub(bytes).ok_or(Error::Limit("mesh plan"))?;
            Ok(())
        };
        charge(count * 256 + scene.masks.len())?;
        let atlas = self.atlas_order.resolve(&self.model, &scene.items)?;
        let mut spatial = 4096usize;
        let a = (pose.scale * pose.rot.cos()) as f64;
        let b = (pose.scale * pose.rot.sin()) as f64;
        let mirror = primary.metadata.field("mirror").flag_or(false)?;
        let view = Affine {
            a: if mirror { -a } else { a },
            b: if mirror { -b } else { b },
            c: -b,
            d: a,
            x: w as f64 * 0.5 + pose.x as f64 - primary.screen.origin_x,
            y: h as f64 * 0.5 + pose.y as f64 - primary.screen.origin_y,
        };
        if !view.x.is_finite() || !view.y.is_finite() {
            return Err(Error::Invalid("non-finite viewport"));
        }
        let mut paths = WarpPaths::new(&scene.warps);
        self.meshes.truncate(count);
        self.order.clear();
        self.ops.clear();
        for (i, it) in scene.items.iter().enumerate() {
            if !it.depth.is_finite() {
                return Err(Error::Invalid("non-finite depth"));
            }
            let n = it.grid.points();
            charge(
                n * (32 + if it.material.corners.is_some() { 4 } else { 0 }) + it.masks.len() * 4,
            )?;
            let top = self.grid.topology(it.grid)?;
            let m = if i == self.meshes.len() {
                self.meshes.push(Mesh {
                    atlas: 0,
                    tile: [0; 4],
                    topology: top.clone(),
                    positions: Vec::new(),
                    masks: vec![],
                    material: it.material,
                    effects: vec![],
                    coverage: 0,
                });
                self.meshes.last_mut().unwrap()
            } else {
                &mut self.meshes[i]
            };
            m.topology = top;
            m.atlas = self.atlas_order.indices[i];
            m.tile = [it.icon.left, it.icon.top, it.icon.width, it.icon.height];
            m.material = it.material;
            m.masks.clear();
            m.masks.extend(it.masks.iter());
            let map = Mapping {
                transform: it.transform,
                bounds: it.bounds,
                own: it.patch.map(|k| &scene.patches[k]),
                first: it.parent,
                stop: it.boundary,
                offset: it.offset,
                view,
                canvas: [w, h],
            };
            if !self
                .grid
                .generate_prepared(i, &map, &mut paths, &m.topology, &mut m.positions)?
            {
                m.coverage = coverage(&m.positions, usize::from(m.topology.grid.cols), w, h);
            }
            passes(m, w, h, &mut spatial)?;
            charge(m.effects.len() * std::mem::size_of::<Pass>())?;
            self.order.push(i);
        }
        let states = &mut self.mask_states;
        states.clear();
        states.resize(scene.masks.len(), 0);
        let mut bytes = 0;
        fn visit_mask(
            id: usize,
            states: &mut [u8],
            scene: &scene::Scene,
            ops: &mut Vec<Op>,
            bytes: &mut u64,
            size: u64,
        ) -> Result<()> {
            match states[id] {
                1 => return Err(Error::Invalid("cyclic stencil")),
                2 => return Ok(()),
                _ => {}
            }
            states[id] = 1;
            *bytes += size;
            if *bytes > 64 * 1024 * 1024 {
                return Err(Error::Limit("stencil pixels"));
            }
            ops.push(Op::BeginMask(id));
            for &i in &scene.masks[id] {
                for sub in scene.items[i].masks.iter() {
                    visit_mask(sub, states, scene, ops, bytes, size)?;
                }
                ops.push(Op::Mask(id, i));
            }
            ops.push(Op::EndMask(id));
            states[id] = 2;
            Ok(())
        }
        for item in &scene.items {
            for mask in item.masks.iter() {
                visit_mask(
                    mask,
                    states,
                    &scene,
                    &mut self.ops,
                    &mut bytes,
                    u64::from(w) * u64::from(h),
                )?;
            }
        }
        self.order.sort_unstable_by(|&i, &j| {
            let (a, b) = (&scene.items[i], &scene.items[j]);
            a.depth
                .partial_cmp(&b.depth)
                .unwrap()
                .then(a.priority.cmp(&b.priority))
                .then(i.cmp(&j))
        });
        self.ops.extend(self.order.iter().copied().map(Op::Color));
        charge(self.ops.len() * std::mem::size_of::<Op>())?;
        let mut work = 0;
        for &op in &self.ops {
            if let Some(i) = op.mesh() {
                let m = &self.meshes[i];
                if matches!(op, Op::Color(_)) && m.material.mode >= 268 {
                    for p in &m.effects {
                        let [l, t, r, b] = p.rect;
                        work += u64::from(r - l) * u64::from(b - t) + m.coverage;
                    }
                } else {
                    work += m.coverage;
                }
                if work > COVER_LIMIT {
                    return Err(Error::Limit("pixel coverage"));
                }
            }
        }
        self.records.recycle(scene);
        Ok(Frame(FrameView {
            width: w,
            height: h,
            clear: primary.clear_color,
            smooth: pose.smoothing,
            atlases: atlas,
            meshes: &self.meshes,
            ops: &self.ops,
            mask_count: states.len(),
            coverage_work: work,
            model: &self.model,
        }))
    }
}
