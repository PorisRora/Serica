// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{finite, Error, Result, Value as V};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

type Random = [u32; 4];
fn seeded(seed: u32) -> Random {
    [123456789, 362436069, 521288629, seed]
}
fn next(r: &mut Random) -> u32 {
    let t = r[0] ^ (r[0] << 11);
    let n = r[3] ^ (r[3] >> 19) ^ t ^ (t >> 8);
    *r = [r[1], r[2], r[3], n];
    n
}
fn new_seed() -> u32 {
    static SEEDS: OnceLock<Mutex<Random>> = OnceLock::new();
    let pool = SEEDS.get_or_init(|| {
        let seconds = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Mutex::new(seeded(seconds as u32))
    });
    let mut rng = pool.lock().unwrap_or_else(|p| p.into_inner());
    next(&mut rng)
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Interval,
    Closing,
    Hold,
    Opening,
}
#[derive(Clone, Debug)]
struct Eye {
    name: String,
    begin: f32,
    end: f32,
    min: f32,
    max: f32,
    duration: f32,
    position: f32,
    timer: f32,
    phase: Phase,
    active: bool,
}
impl Eye {
    fn layout(&self) -> [f32; 5] {
        [self.begin, self.end, self.min, self.max, self.duration]
    }
    fn interval(&mut self, rng: &mut Random) {
        let fraction = ((next(rng) & 0x7fffff) as f32) * f32::EPSILON;
        self.timer = self.min + (self.max - self.min) * fraction;
    }
    fn advance(&mut self, dt: f32, rng: &mut Random) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        for _ in 0..128 {
            match self.phase {
                Phase::Interval => {
                    self.timer -= dt;
                    if self.timer > 0. {
                        return Ok(());
                    }
                    self.phase = Phase::Closing;
                }
                Phase::Closing => {
                    self.position += (dt * 2.5 / self.duration) * (self.end - self.begin);
                    if self.position < self.end {
                        return Ok(());
                    }
                    self.position = self.end;
                    self.timer = self.duration / 5.;
                    self.phase = Phase::Hold;
                }
                Phase::Hold => {
                    self.timer -= dt;
                    if self.timer > 0. {
                        return Ok(());
                    }
                    self.phase = Phase::Opening;
                    self.interval(rng);
                }
                Phase::Opening => {
                    self.position -= (dt * 2.5 / self.duration) * (self.end - self.begin);
                    if self.position > self.begin {
                        return Ok(());
                    }
                    self.position = self.begin;
                    self.phase = Phase::Interval;
                }
            }
        }
        Err(Error::Limit("PSB blink phase transitions"))
    }
    fn sample(&self, v: f32) -> Result<f32> {
        if v < self.begin || v > self.end {
            return Ok(v);
        }
        finite(v + (self.end - v) * (self.position - self.begin) / (self.end - self.begin))
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Blink {
    eyes: Vec<Eye>,
    last: Vec<usize>,
    rng: Random,
}
impl Blink {
    pub fn new(md: &V, seed: Option<u32>) -> Result<Self> {
        let mut out = Self {
            eyes: vec![],
            last: vec![],
            rng: seeded(0),
        };
        let list = md.field("eyeControl");
        if list.is_null() {
            return Ok(out);
        }
        if list.as_array()?.len() > 128 {
            return Err(Error::Limit("PSB eyes"));
        }
        let mut last = BTreeMap::new();
        for r in list.array() {
            let boolean = |name| match r.field(name) {
                V::Null => Ok(false),
                V::Bool(v) => Ok(*v),
                V::Int(v) => Ok(*v != 0),
                _ => Err(Error::Invalid("blink flag")),
            };
            if !boolean("enabled")? {
                continue;
            }
            let begin = r.field("beginFrame").finite()?;
            let end = r.field("endFrame").finite()?;
            let min = r.field("blinkIntervalMin").finite()?;
            let max = r.field("blinkIntervalMax").finite()?;
            let duration = r.field("blinkFrameCount").finite()?;
            let name = r.field("label").as_str()?;
            if name.is_empty()
                || end <= begin
                || duration <= 0.
                || min < 0.
                || max < min
                || max <= 0.
                || !(end - begin).is_finite()
                || (begin.trunc(), end.trunc()) != (begin, end)
            {
                return Err(Error::Unsupported("PSB eye interval"));
            }
            if out.eyes.is_empty() {
                out.rng = seeded(seed.unwrap_or_else(new_seed));
            }
            let mut eye = Eye {
                name: name.to_owned(),
                begin,
                end,
                min,
                max,
                duration,
                position: begin,
                timer: 0.,
                phase: Phase::Interval,
                active: boolean("blinkEnabled")?,
            };
            eye.interval(&mut out.rng);
            last.insert(name, out.eyes.len());
            out.eyes.push(eye);
        }
        // Each published variable receives just the last authored envelope.
        out.last = last.into_values().collect();
        Ok(out)
    }
    pub fn enabled(&self) -> bool {
        self.eyes.iter().any(|eye| eye.active)
    }
    pub fn set_enabled(&mut self, on: bool) {
        for eye in &mut self.eyes {
            if eye.active == on {
                continue;
            }
            eye.active = on;
            if !on {
                eye.phase = Phase::Interval;
                eye.position = eye.begin;
                eye.interval(&mut self.rng);
            }
        }
    }
    pub fn advance(&mut self, frames: f32) -> Result<()> {
        if frames > 0. {
            for eye in &mut self.eyes {
                eye.advance(frames, &mut self.rng)?;
            }
        }
        Ok(())
    }
    pub fn apply(&self, vars: &mut BTreeMap<String, f32>) -> Result<()> {
        for &i in &self.last {
            let eye = &self.eyes[i];
            if let Some(v) = vars.get_mut(&eye.name) {
                *v = eye.sample(*v)?;
            } else {
                vars.insert(eye.name.clone(), eye.sample(eye.begin)?);
            }
        }
        Ok(())
    }
    pub fn share_random(&mut self, other: &Self) {
        self.rng = other.rng;
    }
    pub fn state(&self) -> V {
        let rows = self
            .eyes
            .iter()
            .map(|e| {
                V::dict([
                    ("label", V::String(e.name.clone())),
                    ("active", V::boolean(e.active)),
                    ("phase", V::num(e.phase as u32)),
                    ("position", V::num(e.position)),
                    ("timer", V::num(e.timer)),
                    ("model", V::nums(e.layout())),
                ])
            })
            .collect();
        V::dict([
            ("eyes", V::Array(rows)),
            (
                "random",
                V::Array(self.rng.into_iter().map(V::num).collect()),
            ),
        ])
    }
    pub fn restore(&mut self, v: &V) -> Result<()> {
        let rng = v.field("random").as_array()?;
        let rows = v.field("eyes").as_array()?;
        if rng.len() != 4 || rows.len() != self.eyes.len() {
            return Err(Error::Invalid("saved eye count"));
        }
        for (r, n) in self.rng.iter_mut().zip(rng) {
            *r = n.uint(u32::MAX)?;
        }
        if self.rng == [0; 4] {
            return Err(Error::Invalid("saved blink generator"));
        }
        for (e, r) in self.eyes.iter_mut().zip(rows) {
            if e.name != r.field("label").as_str()?
                || e.layout() != r.field("model").floats::<5>()?
            {
                return Err(Error::Invalid("saved blink model"));
            }
            e.active = r.field("active").bit()?;
            e.phase = [Phase::Interval, Phase::Closing, Phase::Hold, Phase::Opening]
                [r.field("phase").uint(3)? as usize];
            e.position = r.field("position").finite()?;
            e.timer = r.field("timer").finite()?;
            if e.position < e.begin
                || e.position > e.end
                || (e.phase == Phase::Interval && e.position != e.begin)
                || (e.phase == Phase::Hold && e.position != e.end)
                || (!e.active && e.phase != Phase::Interval)
            {
                return Err(Error::Invalid("saved blink envelope"));
            }
        }
        Ok(())
    }
}
impl Blink {
    /// Internal double-buffer copy. Both sides use the same immutable eye layout.
    pub fn sync(&mut self, from: &Self) {
        self.rng = from.rng;
        for (dst, src) in self.eyes.iter_mut().zip(&from.eyes) {
            dst.position = src.position;
            dst.timer = src.timer;
            dst.phase = src.phase;
            dst.active = src.active;
        }
    }
}
