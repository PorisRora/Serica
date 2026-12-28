// SPDX-License-Identifier: GPL-3.0-or-later
//! Player-local spring and two-link pendulum solvers. An immutable copy of
//! the authored state is retained for Step and Skip.
use crate::{
    finite, wind::Wind, AnchorSlots, Command, Error, Object, Pose, Result, Transition, Value as V,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

type Point = [f32; 2];
type Vec3 = [f32; 3];
type Knots = [Vec3; 2];
const GROUP_NAMES: [&str; 3] = ["bust", "hair", "parts"];
const STEP: f32 = 1.1;

fn vec3(v: &V) -> Result<Vec3> {
    Ok([
        v.field("x").finite()?,
        v.field("y").finite()?,
        v.field("z").finite()?,
    ])
}
fn knots(v: &V) -> Result<Knots> {
    let [a, b] = v.as_array()? else {
        return Err(Error::Invalid("PSB knot pair"));
    };
    Ok([vec3(a)?, vec3(b)?])
}
fn saved_knots(v: &V) -> Result<Knots> {
    let [a, b] = v.as_array()? else {
        return Err(Error::Invalid("saved PSB knots"));
    };
    Ok([a.floats()?, b.floats()?])
}
fn pack(v: Knots) -> V {
    V::Array(v.into_iter().map(V::nums).collect())
}
fn collect(v: f32) -> Result<f32> {
    let k = f32::from_bits(0x3d20d97c);
    Ok(((finite(v)? * 1.15) * k).atan() / k)
}
#[derive(Clone, Debug)]
struct Bust {
    gravity: f32,
    spring: f32,
    friction: f32,
    sx: f32,
    sy: f32,
    offset: f32,
    position: Vec3,
    velocity: Vec3,
}
impl Bust {
    fn new(v: &V, state: &V) -> Result<Self> {
        Ok(Self {
            gravity: v.field("gravity").finite()?,
            spring: v.field("spring").finite()?,
            friction: v.field("friction").finite()?,
            sx: v.field("scale_x").finite()?,
            sy: v.field("scale_y").finite()?,
            offset: state.field("ofs").finite()?,
            position: vec3(state.field("p"))?,
            velocity: vec3(state.field("pv"))?,
        })
    }
    fn integrate(&mut self, origin: Vec3, dt: f32, scale: f32, ground: Point) -> Result<Vec3> {
        for (i, &o) in origin.iter().enumerate() {
            self.velocity[i] += (o - self.position[i]) * (self.spring * dt);
            if i < 2 {
                self.velocity[i] += ground[i] * (self.gravity * dt);
            }
            self.velocity[i] -= self.velocity[i] * (self.friction * dt);
            self.position[i] = finite(self.position[i] + self.velocity[i] * dt)?;
        }
        Ok([
            collect((self.position[0] - origin[0]) * scale * self.sx)?,
            collect(((self.position[1] - origin[1]) * scale - self.offset) * self.sy)?,
            0.,
        ])
    }
}
#[derive(Clone, Debug)]
struct Pendulum {
    gravity: f32,
    fx: f32,
    fy: f32,
    elasticity: f32,
    bounce: f32,
    vertical: usize,
    length: Point,
    sx: Point,
    sy: Point,
    speed: f32,
    volume: f32,
    offset: f32,
    phase: f32,
    amplitude: f32,
    rest: Knots,
    position: Knots,
    velocity: Knots,
}
impl Pendulum {
    fn new(v: &V, state: &V) -> Result<Self> {
        let vertical = v.field("ud_eft").uint(1)? as usize;
        let length = v.field("length").floats::<2>()?;
        if length.iter().any(|x| *x < 0.) {
            return Err(Error::Invalid("negative PSB pendulum length"));
        }
        Ok(Self {
            gravity: v.field("gravity").finite()?,
            fx: v.field("friction_x").finite()?,
            fy: v.field("friction_y").finite()?,
            elasticity: v.field("b_rate").finite()?,
            bounce: v.field("v_bound").finite()?,
            vertical,
            length,
            sx: v.field("scale_x").floats()?,
            sy: v.field("scale_y").floats()?,
            speed: v.field("bend_spd").finite()?,
            volume: v.field("bend_vol").finite()?,
            offset: state.field("ofs").finite()?,
            phase: state.field("bendR").finite()?,
            amplitude: state.field("bendS").finite()?,
            rest: knots(state.field("bp"))?,
            position: knots(state.field("p"))?,
            velocity: knots(state.field("pv"))?,
        })
    }
    fn integrate(
        &mut self,
        origin: Vec3,
        dt: f32,
        scale: f32,
        ground: Point,
        wind: &Wind,
    ) -> Result<Vec3> {
        let mut previous = origin;
        let mut rest = origin;
        let mut horizontal = [0.; 2];
        let mut vertical = 0.;
        for (i, output) in horizontal.iter_mut().enumerate() {
            let p = &mut self.position[i];
            let v = &mut self.velocity[i];
            rest[1] = finite(rest[1] + self.length[i])?;
            self.rest[i] = rest;
            let delta = [previous[0] - p[0], previous[1] - p[1], previous[2] - p[2]];
            let squared = finite(delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2])?;
            if squared > self.length[i] * self.length[i] {
                let distance = squared.sqrt();
                if distance > 0.015625 {
                    let inv = 1. / distance;
                    let normal = delta.map(|d| d * inv);
                    let excess = distance - self.length[i];
                    let impulse = if i == 0 {
                        excess * self.elasticity * dt
                    } else {
                        for k in 0..3 {
                            p[k] += normal[k] * excess;
                        }
                        let dot = normal[0] * v[0] + normal[1] * v[1] + normal[2] * v[2];
                        dot * (-self.bounce) * dt
                    };
                    for k in 0..3 {
                        v[k] += normal[k] * impulse;
                    }
                }
            }
            v[0] += ground[0] * (self.gravity * dt);
            v[1] += ground[1] * (self.gravity * dt);
            // Wind is an impulse at the old X, independent of the time step.
            if let Some(power) = wind.at(p[0]) {
                v[0] += power;
            }
            v[0] -= (v[0] * self.fx) * dt;
            v[1] -= (v[1] * self.fy) * dt;
            for k in 0..3 {
                p[k] = finite(p[k] + v[k] * dt)?;
            }
            *output = collect((p[0] - rest[0]) * self.sx[i] * scale)?;
            if i == self.vertical {
                vertical = collect((self.offset - (rest[1] - p[1])) * self.sy[i] * scale)?;
            }
            previous = *p;
        }
        self.amplitude = if vertical.abs() > 28. {
            (self.amplitude + dt * 0.03125).min(1.)
        } else {
            (self.amplitude - dt * 0.03125).max(0.)
        };
        self.phase = (self.phase + (self.amplitude * self.speed) * dt) % std::f32::consts::TAU;
        let flutter = self.phase.sin() * self.amplitude * self.volume;
        Ok([
            finite(horizontal[1] + flutter)?,
            finite(horizontal[0] - flutter)?,
            vertical,
        ])
    }
}
#[derive(Clone, Debug)]
enum Solver {
    Spring(Bust),
    Pendulum(Pendulum),
}
#[derive(Clone, Debug)]
struct Binding {
    group: usize,
    point: String,
    slot: usize,
    names: Vec<String>,
}
#[derive(Clone, Debug)]
struct Control {
    solver: Solver,
    origin: Vec3,
    anchor: Point,
    previous: Point,
    first: bool,
}
impl Control {
    fn sample(
        &mut self,
        target: Point,
        dt: f32,
        scale: f32,
        ground: Point,
        wind: &Wind,
    ) -> Result<Vec3> {
        if self.first {
            self.first = false;
            self.anchor = [
                finite(self.origin[0] - target[0])?,
                finite(self.origin[1] - target[1])?,
            ];
        } else {
            self.origin[0] = finite(self.anchor[0] + target[0])?;
            self.origin[1] = finite(self.anchor[1] + target[1])?;
        }
        match &mut self.solver {
            Solver::Spring(s) => s.integrate(self.origin, dt, scale, ground),
            Solver::Pendulum(s) => s.integrate(self.origin, dt, scale, ground, wind),
        }
    }
    fn advance(
        &mut self,
        target: Point,
        frames: f32,
        scale: f32,
        ground: Point,
        wind: &Wind,
    ) -> Result<Vec3> {
        let result = if self.first {
            self.sample(target, 0., scale, ground, wind)?
        } else {
            let mut elapsed = 0.;
            loop {
                let step = (frames - elapsed).min(STEP);
                elapsed += step;
                let rate = elapsed / frames;
                let point =
                    std::array::from_fn(|i| self.previous[i] * (1. - rate) + target[i] * rate);
                let v = self.sample(point, step, scale, ground, wind)?;
                if elapsed >= frames - f32::EPSILON {
                    break v;
                }
            }
        };
        self.previous = target;
        Ok(if result.iter().all(|v| v.abs() <= 0.01) {
            [0.; 3]
        } else {
            result
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Physics {
    base_scale: f32,
    wind: Wind,
    forces: [Option<Transition>; 3],
    offsets: [Point; 3],
    bindings: Arc<[Binding]>,
    pub(crate) points: AnchorSlots,
    loaded: Arc<[Control]>,
    controls: Vec<Control>,
    pub output: BTreeMap<String, f32>,
}
impl Physics {
    pub fn new(md: &V, seed: Option<u32>) -> Result<Self> {
        let mut bindings = Vec::new();
        let mut points = AnchorSlots::default();
        let mut controls = Vec::new();
        for (group, name) in ["bustControl", "hairControl", "partsControl"]
            .into_iter()
            .enumerate()
        {
            let list = md.field(name);
            if list.is_null() {
                continue;
            }
            if list.as_array()?.len() > 1024 {
                return Err(Error::Limit("physics group"));
            }
            for r in list.array() {
                if !r.field("enabled").flag_or(false)? {
                    continue;
                }
                if controls.len() >= 1024 {
                    return Err(Error::Limit("physics controllers"));
                }
                let param = r.required("param")?;
                let point = r.field("baseLayer").as_str()?.to_owned();
                let mut names = vec![r.field("var_lr").as_str()?.to_owned()];
                let solver = if group == 0 {
                    Solver::Spring(Bust::new(r, param)?)
                } else {
                    names.push(r.field("var_lrm").as_str()?.to_owned());
                    Solver::Pendulum(Pendulum::new(r, param)?)
                };
                names.push(r.field("var_ud").as_str()?.to_owned());
                bindings.push(Binding {
                    group,
                    slot: points.bind(&point),
                    point,
                    names,
                });
                controls.push(Control {
                    solver,
                    origin: vec3(param.field("op"))?,
                    first: true,
                    anchor: [0.; 2],
                    previous: [0.; 2],
                });
            }
        }
        let base_scale = md.get("scale").map(V::finite).transpose()?.unwrap_or(1.);
        if base_scale == 0. && !controls.is_empty() {
            return Err(Error::Invalid("zero physics scale"));
        }
        Ok(Self {
            base_scale,
            wind: Wind::new(seed),
            forces: Default::default(),
            offsets: [[0.; 2]; 3],
            bindings: bindings.into(),
            points,
            loaded: controls.clone().into(),
            controls,
            output: BTreeMap::new(),
        })
    }
    pub fn empty(&self) -> bool {
        self.controls.is_empty()
    }
    pub fn reset(&mut self) {
        self.output.clear();
        for binding in self.bindings.iter() {
            for key in &binding.names {
                self.output.insert(key.clone(), 0.);
            }
        }
        for force in self.forces.iter_mut().flatten() {
            force.skip();
        }
        self.offsets = [[0.; 2]; 3];
        self.controls.clone_from_slice(&self.loaded);
    }
    pub fn reanchor(&mut self) {
        for control in &mut self.controls {
            control.first = true;
        }
    }
    pub fn start_wind(&mut self, params: [f32; 5]) -> Result<()> {
        self.wind.start(params, self.base_scale)
    }
    pub fn stop_wind(&mut self) {
        self.wind.stop();
    }
    pub fn assign(&mut self, src: &Self) -> Result<()> {
        self.wind.assign(&src.wind, self.base_scale)?;
        for (to, from) in self.forces.iter_mut().zip(&src.forces) {
            if from.is_some() {
                *to = from.clone();
            } else if to.is_some() {
                *to = Some(Transition::with_values(2, [0.; 4]));
            }
        }
        Ok(())
    }
    pub fn set_force(
        &mut self,
        name: &str,
        value: Point,
        dt: f32,
        easing: f32,
        append: bool,
    ) -> Result<()> {
        let Some(i) = GROUP_NAMES.iter().position(|g| *g == name) else {
            return Ok(());
        };
        let cmd = Command::eased([finite(value[0])?, finite(value[1])?, 0., 0.], dt, easing)?;
        if let Some(c) = self.forces[i].as_mut() {
            c.set_command(cmd, append)?;
        } else {
            let mut c = Transition::with_values(2, [0.; 4]);
            c.set_command(cmd, append)?;
            self.forces[i] = Some(c);
        }
        Ok(())
    }
    pub fn force(&self, name: &str) -> Point {
        GROUP_NAMES
            .iter()
            .position(|g| *g == name)
            .and_then(|i| self.forces[i].as_ref())
            .map(|c| [c.current[0], c.current[1]])
            .unwrap_or([0.; 2])
    }
    pub fn advance(
        &mut self,
        frames: f32,
        pose: &Pose,
        scales: [f32; 3],
        outer_rot: f32,
    ) -> Result<()> {
        if !(0.0..=4096. * STEP).contains(&frames) {
            return Err(Error::Limit("PSB physics time step"));
        }
        if frames == 0. {
            self.output.clear();
            return Ok(());
        }
        let angle = finite(pose.rot + outer_rot)?;
        let ground = [angle.sin(), angle.cos()];
        let (sn, cs) = (pose.rot.sin(), pose.rot.cos());
        let rotate = outer_rot.abs() > f32::EPSILON;
        let (os, oc) = if rotate {
            (outer_rot.sin(), outer_rot.cos())
        } else {
            (0., 1.)
        };
        // The force controller supplies a velocity for the entire step.
        for (force, delta) in self.forces.iter_mut().zip(&mut self.offsets) {
            if let Some(c) = force {
                c.process(frames)?;
                for (position, velocity) in delta.iter_mut().zip(c.current) {
                    *position = finite(*position + velocity * frames)?;
                }
            }
        }
        self.wind.advance(frames)?;
        if !self
            .controls
            .first()
            .is_some_and(|c| c.first || frames > f32::EPSILON)
        {
            self.output.clear();
            return Ok(());
        }
        let span = self.base_scale * pose.scale;
        if span == 0. || span.is_subnormal() {
            // The collapsed model has no inverse. Forces and wind keep time,
            // but retain the last offsets and rebase at the next valid pose.
            self.reanchor();
            return Ok(());
        }
        let inv = finite(1. / span)?;
        for (c, b) in self.controls.iter_mut().zip(self.bindings.iter()) {
            let mut target = self.offsets[b.group];
            if let Some([px, py]) = self.points.get(b.slot) {
                let x = px * (pose.scale * cs) - py * (pose.scale * sn);
                let y = px * (pose.scale * sn) + py * (pose.scale * cs);
                let (mut wx, mut wy) = (x + pose.x, y + pose.y);
                if rotate {
                    let (dx, dy) = (wx - pose.x, wy - pose.y);
                    wx = pose.x + (oc * dx - os * dy);
                    wy = pose.y + (os * dx + oc * dy);
                }
                target[0] = finite(wx * inv + target[0])?;
                target[1] = finite(wy * inv + target[1])?;
            }
            let result = c.advance(target, frames, scales[b.group], ground, &self.wind)?;
            for (key, v) in b.names.iter().zip(result) {
                if let Some(slot) = self.output.get_mut(key) {
                    *slot = v;
                } else {
                    self.output.insert(key.clone(), v);
                }
            }
        }
        Ok(())
    }
    pub fn state(&self) -> V {
        let forces = self
            .forces
            .iter()
            .zip(self.offsets)
            .map(|(force, offset)| {
                let mut row = Object::new();
                row.insert("offset".into(), V::nums(offset));
                if let Some(c) = force {
                    row.insert("channel".into(), c.state());
                }
                V::Object(row)
            })
            .collect();
        let controls = self
            .controls
            .iter()
            .zip(self.bindings.iter())
            .map(|(c, b)| {
                let mut row = Object::new();
                row.insert("group".into(), V::num(b.group as u32));
                row.insert("point".into(), V::String(b.point.clone()));
                row.insert("first".into(), V::boolean(c.first));
                row.insert("origin".into(), V::nums(c.origin));
                row.insert("anchor".into(), V::nums(c.anchor));
                row.insert("previous".into(), V::nums(c.previous));
                match &c.solver {
                    Solver::Spring(s) => {
                        row.insert("position".into(), V::nums(s.position));
                        row.insert("velocity".into(), V::nums(s.velocity));
                    }
                    Solver::Pendulum(s) => {
                        row.insert("position".into(), pack(s.position));
                        row.insert("velocity".into(), pack(s.velocity));
                        row.insert("rest".into(), pack(s.rest));
                        row.insert("flutter".into(), V::nums([s.phase, s.amplitude]));
                    }
                }
                V::Object(row)
            })
            .collect();
        let output = self
            .output
            .iter()
            .map(|(name, &v)| (name.clone(), V::num(v)))
            .collect();
        V::dict([
            ("wind", self.wind.state()),
            ("forces", V::Array(forces)),
            ("controls", V::Array(controls)),
            ("output", V::Object(output)),
        ])
    }
    pub fn restore(&mut self, root: &V) -> Result<()> {
        self.wind.restore(root.field("wind"), self.base_scale)?;
        let forces = root.field("forces").as_array()?;
        if forces.len() != 3 {
            return Err(Error::Invalid("saved physics force count"));
        }
        for (i, row) in forces.iter().enumerate() {
            self.offsets[i] = row.field("offset").floats()?;
            self.forces[i] = row
                .get("channel")
                .map(|c| Transition::from_state(c, 2))
                .transpose()?;
            if self.forces[i].is_none() && self.offsets[i] != [0.; 2] {
                return Err(Error::Invalid("saved physics force offset"));
            }
        }
        let controls = root.field("controls").as_array()?;
        if controls.len() != self.controls.len() {
            return Err(Error::Invalid("saved physics model"));
        }
        self.controls.clone_from_slice(&self.loaded);
        let mut allowed = BTreeSet::new();
        for ((c, b), row) in self
            .controls
            .iter_mut()
            .zip(self.bindings.iter())
            .zip(controls)
        {
            if row.field("group").uint(2)? as usize != b.group
                || row.field("point").as_str()? != b.point
            {
                return Err(Error::Invalid("saved physics binding"));
            }
            allowed.extend(b.names.iter().map(String::as_str));
            c.first = row.field("first").bit()?;
            c.origin = row.field("origin").floats()?;
            c.anchor = row.field("anchor").floats()?;
            c.previous = row.field("previous").floats()?;
            match &mut c.solver {
                Solver::Spring(s) => {
                    s.position = row.field("position").floats()?;
                    s.velocity = row.field("velocity").floats()?;
                }
                Solver::Pendulum(s) => {
                    s.position = saved_knots(row.field("position"))?;
                    s.velocity = saved_knots(row.field("velocity"))?;
                    s.rest = saved_knots(row.field("rest"))?;
                    [s.phase, s.amplitude] = row.field("flutter").floats::<2>()?;
                }
            }
        }
        self.output.clear();
        for (name, v) in root.field("output").as_object()? {
            if !allowed.contains(name.as_str()) {
                return Err(Error::Invalid("saved physics output name"));
            }
            self.output.insert(name.clone(), v.finite()?);
        }
        Ok(())
    }
}
impl Physics {
    pub fn sync(&mut self, source: &Self) {
        self.wind.sync(&source.wind);
        self.offsets = source.offsets;
        for (a, b) in self.forces.iter_mut().zip(&source.forces) {
            match (a.as_mut(), b.as_ref()) {
                (Some(to), Some(from)) => to.sync(from),
                _ => *a = b.clone(),
            }
        }
        self.controls.clone_from_slice(&source.controls);
        crate::transition::sync_scalars(&mut self.output, &source.output);
    }
}
