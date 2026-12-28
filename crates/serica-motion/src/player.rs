// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    blink::Blink,
    controls::{Mouths, Orbits, Selectors},
    graph::Graph,
    metadata::Stereo,
    physics::Physics,
    transition::Channels,
    wind::Rotation,
    *,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

macro_rules! trace {
    ($p:expr,$($args:tt)*) => {
        if $p.log.recording() { $p.log.push(format!($($args)*))?; }
    }
}
mod api;
mod buffers;
mod log;
mod save;
mod timelines;
pub use api::{method_arity, PLAYER_METHODS};
use log::ApiLog;
pub use timelines::timeline_key;
use timelines::Playing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Physics,
    Eye,
    Brow,
    Transition,
    Mouth,
    Talk,
    Selector,
    Immediate,
}
type Scalars = BTreeMap<String, f32>;
type Names = BTreeSet<String>;

/// Immutable, model-specific decisions are shared by snapshots and script clones.
#[derive(Debug)]
struct Layout {
    meta: PlayerMetadata,
    routes: BTreeMap<String, Route>,
    instant: Names,
    timelines: BTreeMap<String, usize>,
}
impl Layout {
    fn new(m: &Model) -> Result<Self> {
        let metadata = &m.metadata;
        let mut routes = BTreeMap::new();
        let mut instant = Names::new();
        let mut timelines = BTreeMap::new();
        for (group, kind) in [
            ("bustControl", Route::Physics),
            ("hairControl", Route::Physics),
            ("partsControl", Route::Physics),
            ("eyeControl", Route::Eye),
            ("eyebrowControl", Route::Brow),
            ("mouthControl", Route::Mouth),
            ("transitionControl", Route::Transition),
            ("selectorControl", Route::Selector),
            ("immediateControl", Route::Immediate),
        ] {
            let list = metadata.field(group);
            if list.is_null() {
                continue;
            }
            for row in list.as_array()? {
                row.as_object()?;
                match row.field("enabled") {
                    V::Null | V::Bool(false) | V::Int(0) => continue,
                    V::Bool(true) | V::Int(_) => (),
                    _ => return Err(Error::Invalid("PSB control flag")),
                }
                let mut claim = |key, route| -> Result<()> {
                    let name = valid_name(row.field(key).as_str()?)?;
                    if name.is_empty() {
                        return Err(Error::Invalid("PSB control name"));
                    }
                    routes.entry(name.to_owned()).or_insert(route);
                    Ok(())
                };
                if kind == Route::Physics {
                    for key in ["var_lr", "var_ud", "var_lrm"] {
                        if !row.field(key).text().is_empty() {
                            claim(key, kind)?;
                        }
                    }
                } else {
                    claim("label", kind)?;
                    if kind == Route::Mouth
                        && !row.field("talkLabel").is_null()
                        && !row.field("talkLabel").as_str()?.is_empty()
                    {
                        claim("talkLabel", Route::Talk)?;
                    }
                }
            }
        }
        if metadata.get("immediateControl").is_none() {
            for name in ["face_cheek", "face_tears", "face_eye_hi"] {
                if !routes.contains_key(name) {
                    routes.insert(name.to_owned(), Route::Immediate);
                    instant.insert(name.to_owned());
                }
            }
        }
        for item in metadata.field("instantVariableList").array() {
            if let V::String(name) = item {
                instant.insert(name.clone());
            }
        }
        for (idx, t) in m.timelines.iter().enumerate() {
            if timelines.insert(timeline_key(&t.label), idx).is_some() {
                return Err(Error::Unsupported("ambiguous normalized PSB timeline"));
            }
        }
        Ok(Self {
            meta: PlayerMetadata::new(m)?,
            routes,
            instant,
            timelines,
        })
    }
}
use crate::Value as V;

#[derive(Clone, Copy, Debug, Default)]
enum Sampler {
    #[default]
    None,
    Plain(PointSampler),
    Cached(CachedPointSampler),
    Embedded(CachedPointSampler),
}

/// Cloning captures exact independent playback state. Use script_clone for
/// a script-created player, which establishes fresh physical origins.
#[derive(Clone, Debug)]
pub struct Player {
    model: Arc<Model>,
    layout: Arc<Layout>,
    sampler: Sampler,
    scratch: buffers::Scratch,
    log: ApiLog,
    user_transitions: Names,
    variables: Channels,
    buffer: Scalars,
    displayed: Scalars,
    graphs: BTreeMap<String, Graph>,
    selectors: Selectors,
    mouths: Mouths,
    orbits: Orbits,
    eyes: Blink,
    physics: Physics,
    stereo: Stereo,
    active: Vec<Playing>,
    samples: Vec<Option<f32>>,
    differences: BTreeMap<(String, String), Transition>,
    coord: Transition,
    scale: Transition,
    color: Transition,
    grayscale: Transition,
    rot: Rotation,
    outer_rot: Rotation,
    mesh: f32,
    scales: [f32; 3],
    hidden: bool,
    smoothing: bool,
    queuing: bool,
    original: bool,
    dirty: bool,
    view: Pose,
    second: Option<Pose>,
    cache: FrameCache,
    buffered_hidden: bool,
    visibility_changed: bool,
    held: bool,
    display_pending: bool,
}
impl Player {
    pub fn new(model: Arc<Model>) -> Result<Self> {
        Self::construct(model, None)
    }
    pub fn with_seed(model: Arc<Model>, seed: u32) -> Result<Self> {
        Self::construct(model, Some(seed))
    }
    fn construct(model: Arc<Model>, seed: Option<u32>) -> Result<Self> {
        let m = model.primary_archive();
        let md = &m.metadata;
        let layout = Arc::new(Layout::new(m)?);
        let mut variables = Channels::new();
        for row in md.field("variableList").array() {
            if let V::String(key) = row.field("label") {
                variables.entry(key.clone()).or_default();
            }
        }
        for t in &m.timelines {
            for track in &t.variables {
                variables.entry(track.label.clone()).or_default();
            }
        }
        let mut transitions = Names::new();
        for (name, kind) in &layout.routes {
            if *kind == Route::Transition {
                transitions.insert(name.clone());
            }
            if !matches!(*kind, Route::Immediate | Route::Physics) {
                variables.entry(name.clone()).or_default();
            }
        }
        if variables.len() > 4096 {
            return Err(Error::Limit("PSB model variables"));
        }
        let mut graphs = BTreeMap::new();
        for (group, kind) in [("eyeControl", Route::Eye), ("eyebrowControl", Route::Brow)] {
            for row in md.field(group).array() {
                if !row.field("enabled").flag() {
                    continue;
                }
                let name = row.field("label").as_str()?;
                if layout.routes.get(name) != Some(&kind) || graphs.contains_key(name) {
                    continue;
                }
                let graph = Graph::new(row)?;
                variables
                    .get_mut(name)
                    .ok_or(Error::Invalid("PSB expression label"))?
                    .immediate(graph.initial());
                graphs.insert(name.to_owned(), graph);
            }
        }
        let selectors = Selectors::new(md.field("selectorControl"), &transitions, &mut variables)?;
        let mut out = Self {
            model: model.clone(),
            layout,
            sampler: Sampler::None,
            log: ApiLog::default(),
            scratch: buffers::Scratch::default(),
            user_transitions: Names::new(),
            variables,
            buffer: Scalars::new(),
            displayed: Scalars::new(),
            graphs,
            selectors,
            mouths: Mouths::new(md.field("mouthControl"))?,
            orbits: Orbits::new(md.field("orbitControl"))?,
            eyes: Blink::new(md, seed)?,
            physics: Physics::new(md, seed)?,
            stereo: Stereo::default(),
            active: vec![],
            samples: vec![None; m.timelines.len()],
            differences: BTreeMap::new(),
            coord: Transition::with_values(2, [0.; 4]),
            scale: Transition::scalar(1.),
            color: Transition::with_values(4, [128., 128., 128., 255.]),
            grayscale: Transition::default(),
            rot: Rotation::default(),
            outer_rot: Rotation::default(),
            mesh: 1.,
            scales: [1.; 3],
            hidden: false,
            smoothing: true,
            queuing: false,
            original: false,
            dirty: false,
            view: Pose::default(),
            second: None,
            cache: FrameCache::default(),
            buffered_hidden: false,
            visibility_changed: false,
            held: false,
            display_pending: false,
        };
        out.refresh()?;
        out.view = out.current_pose(false)?;
        out.stereo = Stereo::new(&out.model, &out.view)?;
        out.cache.evaluate(&out.model, &out.view, None, true)?;
        Ok(out)
    }
    pub fn init_core(&mut self) -> Result<()> {
        let mut fresh = Self::new(self.model.clone())?;
        fresh.sampler = self.sampler;
        *self = fresh;
        Ok(())
    }
    pub fn model(&self) -> &Model {
        &self.model
    }
    pub fn model_arc(&self) -> Arc<Model> {
        self.model.clone()
    }
    pub fn metadata(&self) -> &PlayerMetadata {
        &self.layout.meta
    }
    pub fn frame_cache(&self) -> &FrameCache {
        &self.cache
    }
    pub fn set_point_sampler(&mut self, sampler: PointSampler) {
        self.sampler = Sampler::Plain(sampler);
    }
    pub fn set_cached_point_sampler(&mut self, sampler: CachedPointSampler) {
        self.sampler = Sampler::Cached(sampler);
    }
    /// Install the renderer's standalone implementation. A later explicit
    /// set_point_sampler or set_cached_point_sampler always takes precedence.
    pub fn set_embedded_point_sampler(&mut self, fallback: CachedPointSampler) {
        self.sampler = Sampler::Embedded(fallback);
    }
    /// Supply the actor's renderer only for a player with no point sampler.
    /// Preserve callbacks installed by a host before it handed over the player.
    #[inline]
    pub fn ensure_embedded_point_sampler(&mut self, fallback: CachedPointSampler) {
        if matches!(self.sampler, Sampler::None) {
            self.set_embedded_point_sampler(fallback);
        }
    }
    pub fn is_modified(&self) -> bool {
        self.cache.modified()
    }
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }
    pub fn buffered_hidden(&self) -> bool {
        self.buffered_hidden
    }
    pub fn hide(&mut self) {
        self.visibility_changed |= !self.hidden;
        self.hidden = true;
    }
    pub fn show(&mut self) {
        self.visibility_changed |= self.hidden;
        self.hidden = false;
    }
    pub fn pose(&self) -> &Pose {
        if self.stereo.settings.screen != 0 {
            self.second.as_ref().unwrap_or(&self.view)
        } else {
            &self.view
        }
    }
    pub fn display_pose(&self) -> Pose {
        self.try_display_pose()
            .unwrap_or_else(|_| self.pose().clone())
    }
    /// Borrow the evaluated eye unless a command changed visible channels
    /// between ticks, or physics feeds a coupled clamp requiring a fresh map.
    pub fn display_view(&self) -> Result<std::borrow::Cow<'_, Pose>> {
        if self.held || self.second.is_some() || !self.display_pending {
            Ok(std::borrow::Cow::Borrowed(self.pose()))
        } else {
            self.try_display_pose().map(std::borrow::Cow::Owned)
        }
    }
    /// A staged physics walk describes the first evaluated eye. Delayed
    /// channels or stereo can change the visible inputs without advancing time.
    pub fn matches_sampled_pose(&self, visible: &Pose) -> bool {
        let base = &self.view;
        std::ptr::eq(base, visible)
            || (base.mesh_ratio.to_bits() == visible.mesh_ratio.to_bits()
                && base.grayscale.to_bits() == visible.grayscale.to_bits()
                && base.color.map(f32::to_bits) == visible.color.map(f32::to_bits)
                && base.variables.len() == visible.variables.len()
                && base
                    .variables
                    .iter()
                    .zip(&visible.variables)
                    .all(|((ka, a), (kb, b))| ka == kb && a.to_bits() == b.to_bits()))
    }
    pub fn try_display_pose(&self) -> Result<Pose> {
        if self.held || self.second.is_some() {
            return Ok(self.pose().clone());
        }
        let mut pose = self.current_pose(false)?;
        for (k, &v) in &self.displayed {
            pose.variables.insert(k.clone(), v);
        }
        Ok(pose)
    }
    fn transaction<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let mut next = self.clone();
        let v = f(&mut next)?;
        next.display_pending = true;
        next.scratch = std::mem::take(&mut self.scratch);
        *self = next;
        Ok(v)
    }
    fn route(&self, key: &str) -> Route {
        self.layout.routes.get(key).copied().unwrap_or_else(|| {
            if self.user_transitions.contains(key) {
                Route::Transition
            } else {
                Route::Immediate
            }
        })
    }
    pub fn add_user_defined_variable(&mut self, key: &str) -> Result<()> {
        valid_name(key)?;
        if self.layout.routes.contains_key(key)
            || self.layout.instant.contains(key)
            || self.user_transitions.contains(key)
        {
            return Ok(());
        }
        if self.variables.len() >= 4096 && !self.variables.contains_key(key) {
            return Err(Error::Limit("PSB variables"));
        }
        self.user_transitions.insert(key.to_owned());
        self.variables.insert(key.to_owned(), Transition::default());
        self.dirty = true;
        Ok(())
    }
    fn write_variable(
        &mut self,
        key: &str,
        value: f32,
        duration: f32,
        easing: f32,
        append: bool,
    ) -> Result<bool> {
        valid_name(key)?;
        finite(value)?;
        finite(duration)?;
        finite(easing)?;
        let route = self.route(key);
        let mut handled = true;
        match route {
            Route::Eye | Route::Brow => {
                let c = Command::scalar(value, duration, easing)?;
                let channel = self
                    .variables
                    .get_mut(key)
                    .ok_or(Error::Invalid("expression receiver"))?;
                let graph = self
                    .graphs
                    .get_mut(key)
                    .ok_or(Error::Invalid("expression graph"))?;
                channel.immediate(graph.command(channel.get(), c, append)?);
            }
            Route::Selector => self.selectors.command(
                key,
                Command::scalar(value, duration, easing)?,
                append,
                &mut self.variables,
            )?,
            Route::Mouth | Route::Talk => {
                let c = Command::scalar(
                    value,
                    if route == Route::Mouth { 0. } else { duration },
                    easing,
                )?;
                self.mouths.command(key, c, append)?;
            }
            Route::Physics => handled = false,
            Route::Transition if self.selectors.owns(key) => handled = false,
            Route::Transition | Route::Immediate => {
                if self.variables.len() >= 4096 && !self.variables.contains_key(key) {
                    return Err(Error::Limit("PSB variables"));
                }
                if route == Route::Immediate {
                    if let Some(c) = self.variables.get_mut(key) {
                        c.immediate(value);
                    } else {
                        self.variables
                            .insert(key.to_owned(), Transition::scalar(value));
                    }
                    if let Some(slot) = self.buffer.get_mut(key) {
                        *slot = value;
                    } else {
                        self.buffer.insert(key.to_owned(), value);
                    }
                } else {
                    let command = Command::scalar(value, duration, easing)?;
                    if let Some(c) = self.variables.get_mut(key) {
                        c.set_command(command, append)?;
                    } else {
                        let mut c = Transition::default();
                        c.set_command(command, append)?;
                        self.variables.insert(key.to_owned(), c);
                    }
                }
            }
        }
        self.dirty = true;
        Ok(handled)
    }
    pub fn set_variable(
        &mut self,
        key: &str,
        value: f32,
        duration: f32,
        easing: f32,
    ) -> Result<()> {
        trace!(
            self,
            "SetVariable {key} {value:.6} {duration:.6} {easing:.6}"
        );
        if self.write_variable(key, value, duration, easing, self.queuing)? {
            self.displayed.remove(key);
            self.display_pending = true;
        }
        Ok(())
    }
    pub fn get_variable(&self, name: &str) -> f32 {
        self.buffer
            .get(name)
            .or_else(|| self.view.variables.get(name))
            .copied()
            .unwrap_or_default()
    }
    pub fn set_variable_diff(
        &mut self,
        module: &str,
        key: &str,
        value: f32,
        duration: f32,
        easing: f32,
    ) -> Result<()> {
        let k = (valid_name(module)?.to_owned(), valid_name(key)?.to_owned());
        let c = Command::scalar(value, duration, easing)?;
        if self.differences.len() >= 4096 && !self.differences.contains_key(&k) {
            return Err(Error::Limit("PSB difference channels"));
        }
        trace!(
            self,
            "SetVariableDiff {module} {key} {value:.6} {duration:.6} {easing:.6}"
        );
        if let Some(receiver) = self.differences.get_mut(&k) {
            receiver.set_command(c, self.queuing)?;
        } else {
            let mut receiver = Transition::default();
            receiver.set_command(c, self.queuing)?;
            self.differences.insert(k, receiver);
        }
        self.display_pending = true;
        Ok(())
    }
    pub fn get_variable_diff(&self, module: &str, key: &str) -> f32 {
        if self.differences.is_empty() {
            return 0.;
        }
        self.differences
            .get(&(module.to_owned(), key.to_owned()))
            .map(Transition::get)
            .unwrap_or(0.)
    }
    fn refresh(&mut self) -> Result<()> {
        let copied =
            crate::transition::sync_prefix(&mut self.buffer, &self.variables, |dst, channel| {
                *dst = channel.get()
            });
        // The buffer can also contain output-only controller values. Unlike
        // sync_map, refresh must keep such entries until their owner updates.
        if copied < self.variables.len() {
            for (k, c) in self.variables.iter().skip(copied) {
                if let Some(v) = self.buffer.get_mut(k) {
                    *v = c.get();
                } else {
                    self.buffer.insert(k.clone(), c.get());
                }
            }
        }
        self.eyes.apply(&mut self.buffer)?;
        self.mouths.publish(&mut self.buffer);
        Ok(())
    }
    fn sampled_grayscale(&self) -> f32 {
        (self.grayscale.get().clamp(0., 1.) * 255.).floor() / 255.
    }
    fn sample_transform(&self, pose: &mut Pose) -> Result<()> {
        pose.rot = self.rot.get();
        pose.x = self.coord.current[0];
        pose.y = self.coord.current[1];
        pose.scale = self.scale.get();
        if self.original {
            pose.scale = finite(pose.scale / self.model.primary_archive().scale as f32)?;
        }
        pose.grayscale = self.sampled_grayscale();
        pose.color = self.color.current;
        Ok(())
    }
    fn current_pose(&self, evaluate: bool) -> Result<Pose> {
        let mut pose = Pose::default();
        self.fill_pose(&mut pose, evaluate, &self.view)?;
        Ok(pose)
    }
    fn fill_pose(&self, pose: &mut Pose, evaluate: bool, previous: &Pose) -> Result<()> {
        if !evaluate {
            pose.sync_transform(previous);
        }
        pose.mesh_ratio = self.mesh;
        pose.smoothing = true;
        crate::transition::sync_scalars(&mut pose.variables, &self.buffer);
        let mut add = |name: &str, v: f32| -> Result<()> {
            if let Some(base) = pose.variables.get_mut(name) {
                *base = finite(*base + v)?;
            } else {
                pose.variables.insert(name.to_owned(), finite(v)?);
            }
            Ok(())
        };
        for play in &self.active {
            let weight = self.samples[play.idx].unwrap_or(1.);
            for (name, c) in &play.offsets {
                add(name, c.get() * weight)?;
            }
        }
        for ((_, name), c) in &self.differences {
            add(name, c.get())?;
        }
        self.layout.meta.reflect_clamps(pose)?;
        if evaluate {
            self.sample_transform(pose)?;
        }
        Ok(())
    }
    fn publish(&mut self, mut pose: Pose, prior: Option<&Self>) -> Result<()> {
        self.stereo.apply(&mut pose, &mut self.second)?;
        let force = self.visibility_changed || self.hidden != self.buffered_hidden;
        if let Some(old) = prior {
            self.cache
                .evaluate_after(&old.cache, &self.model, &pose, Some(&old.view), force)?;
        } else {
            self.cache.evaluate(&self.model, &pose, None, true)?;
        }
        self.view = pose;
        self.buffered_hidden = self.hidden;
        self.visibility_changed = false;
        self.held = false;
        self.display_pending = false;
        Ok(())
    }
    fn publish_physics(&mut self) -> Result<()> {
        for (name, &v) in &self.physics.output {
            if self.variables.len() >= 4096 && !self.variables.contains_key(name) {
                return Err(Error::Limit("physics variable count"));
            }
            if let Some(c) = self.variables.get_mut(name) {
                c.immediate(v);
            } else {
                self.variables.insert(name.clone(), Transition::scalar(v));
            }
            if let Some(slot) = self.buffer.get_mut(name) {
                *slot = v;
            } else {
                self.buffer.insert(name.clone(), v);
            }
        }
        Ok(())
    }
    fn advance_physics(
        &mut self,
        delta: f32,
        evaluator: Option<&mut AnchorEvaluator<'_>>,
    ) -> Result<()> {
        if !self.physics.empty() && self.view.scale != 0. {
            let out = &mut self.physics.points;
            out.clear();
            let points = match self.sampler {
                Sampler::Plain(f) => Some(f(&self.model, &self.view)?),
                Sampler::Cached(f) => Some(f(&self.model, &self.view, &self.cache)?),
                Sampler::Embedded(fallback) => match evaluator {
                    Some(evaluate) => {
                        evaluate(&self.model, &self.view, &self.cache, out)?;
                        None
                    }
                    None => Some(fallback(&self.model, &self.view, &self.cache)?),
                },
                Sampler::None => None,
            };
            if let Some(points) = points {
                for (name, p) in points {
                    out.first(&name, p);
                }
            }
        }
        self.physics
            .advance(delta, &self.view, self.scales, self.outer_rot.get())?;
        let logical = if self.second.is_some() && !self.physics.output.is_empty() {
            Some(self.current_pose(false)?)
        } else {
            None
        };
        let old = &logical.as_ref().unwrap_or(&self.view).variables;
        self.display_pending = self.layout.meta.clamps_depend_on(&self.physics.output);
        if self.displayed.keys().ne(self.physics.output.keys()) {
            self.displayed
                .retain(|k, _| self.physics.output.contains_key(k));
        }
        for name in self.physics.output.keys() {
            let value = if let Some(&v) = old.get(name) {
                v
            } else {
                self.display_pending = true;
                0.
            };
            if let Some(slot) = self.displayed.get_mut(name) {
                *slot = value;
            } else {
                self.displayed.insert(name.clone(), value);
            }
        }
        self.publish_physics()
    }
    fn advance(
        &mut self,
        mut frames: f32,
        prior: &Self,
        evaluator: Option<&mut AnchorEvaluator<'_>>,
    ) -> Result<()> {
        trace!(self, "CalcLayerFrameInfo {frames:.6}");
        if self.log.replaying() {
            frames = self.replay_frame(frames)?;
        }
        if finite(frames)? < 0. {
            return Err(Error::Invalid("negative PSB time step"));
        }
        if frames > 4096. * 1.1 {
            return Err(Error::Limit("PSB time step"));
        }
        if !self.orbits.empty() {
            let mut orbits = std::mem::take(&mut self.orbits);
            orbits.advance(frames, |key, v, dt| {
                self.write_variable(key, v, dt, 0., self.queuing)
                    .map(|_| ())
            })?;
            self.orbits = orbits;
        }
        self.advance_timelines(frames)?;
        for diff in self.differences.values_mut() {
            diff.process(frames)?;
        }
        let process = frames > 0. || self.dirty;
        let mut remaining = frames;
        while remaining > 0. || self.dirty {
            let dt = remaining.min(1.1);
            self.dirty = false;
            self.eyes.advance(dt)?;
            for (name, g) in &mut self.graphs {
                if !g.running() {
                    continue;
                }
                let c = self
                    .variables
                    .get_mut(name)
                    .ok_or(Error::Invalid("PSB expression receiver"))?;
                c.immediate(g.process(c.get(), dt)?);
            }
            self.mouths.process(dt)?;
            self.selectors.process(dt, &mut self.variables)?;
            for c in self.variables.values_mut() {
                if c.animating() {
                    c.process(dt)?;
                }
            }
            self.coord.process(dt)?;
            self.color.process(dt)?;
            self.scale.process(dt)?;
            self.rot.advance(dt)?;
            self.grayscale.process(dt)?;
            self.outer_rot.advance(dt)?;
            remaining -= dt;
        }
        if process {
            self.refresh()?;
        }
        let mut pose = std::mem::take(&mut self.view);
        self.fill_pose(&mut pose, process, &prior.view)?;
        self.publish(pose, Some(prior))?;
        if frames == 0. {
            if self.view.scale == 0. {
                self.physics.reanchor();
            }
            self.displayed.clear();
            return Ok(());
        }
        self.advance_physics(frames, evaluator)
    }
}
