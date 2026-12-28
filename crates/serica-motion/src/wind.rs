// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{controller_exponent, finite, Error, Object, Result, Value as V};
use std::{
    collections::VecDeque,
    f32::consts::{PI, TAU},
    time::{SystemTime, UNIX_EPOCH},
};

fn wrap(mut radians: f32) -> Result<f32> {
    if finite(radians)?.abs() > TAU * 4096. {
        return Err(Error::Limit("rotation wrapping"));
    }
    // Modulo would skip the rounding boundaries of repeated subtraction.
    while radians < 0. {
        radians += TAU;
    }
    while radians >= TAU {
        radians -= TAU;
    }
    Ok(radians)
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Rotation {
    current: f32,
    tween: Option<[f32; 5]>,
    queue: VecDeque<[f32; 3]>,
}
impl Rotation {
    pub fn get(&self) -> f32 {
        self.current
    }
    pub fn animating(&self) -> bool {
        self.tween.is_some() || !self.queue.is_empty()
    }
    pub fn set(&mut self, radians: f32, duration: f32, easing: f32, append: bool) -> Result<()> {
        let value = wrap(radians)?;
        finite(duration)?;
        finite(easing)?;
        if duration <= 0. {
            self.current = value;
            self.tween = None;
            self.queue.clear();
            return Ok(());
        }
        if let Some([_, end, _, phase, rate]) = self.tween {
            if !append && wrap(end)? == value && (1. - phase) / rate < duration {
                return Ok(());
            }
        }
        let cmd = [value, finite(1. / duration)?, controller_exponent(easing)?];
        if !append {
            self.queue.clear();
            self.tween = None;
        }
        if self.queue.len() >= 1024 {
            return Err(Error::Limit("PSB rotation queue"));
        }
        self.queue.push_back(cmd);
        Ok(())
    }
    pub fn advance(&mut self, frames: f32) -> Result<()> {
        loop {
            let [begin, end, exp, phase, rate] = if let Some(t) = self.tween {
                t
            } else {
                let Some([mut end, rate, exp]) = self.queue.pop_front() else {
                    return Ok(());
                };
                if end - self.current > PI {
                    end -= TAU;
                } else if self.current - end > PI {
                    end += TAU;
                }
                [self.current, end, exp, 0., rate]
            };
            let progress = phase + rate * frames;
            if progress - 1. < -0.0001 {
                self.current = wrap(begin + (end - begin) * progress.powf(exp))?;
                self.tween = Some([begin, end, exp, progress, rate]);
                return Ok(());
            }
            self.current = wrap(end)?;
            self.tween = None;
        }
    }
    pub fn skip(&mut self) {
        if let Some(last) = self.queue.back() {
            self.current = last[0];
        } else if let Some([_, end, ..]) = self.tween {
            self.current = end;
            if self.current < 0. {
                self.current += TAU;
            }
            if self.current >= TAU {
                self.current -= TAU;
            }
        }
        self.queue.clear();
        self.tween = None;
    }
    pub fn state(&self) -> V {
        let mut o = Object::new();
        o.insert("current".into(), V::num(self.current));
        o.insert("running".into(), V::boolean(self.tween.is_some()));
        if let Some(t) = self.tween {
            o.insert("tween".into(), V::nums(t));
        }
        o.insert(
            "queue".into(),
            V::Array(self.queue.iter().copied().map(V::nums).collect()),
        );
        V::Object(o)
    }
    pub fn restore(&mut self, s: &V) -> Result<()> {
        let current = s.field("current").finite()?;
        if !(0.0..TAU).contains(&current) {
            return Err(Error::Invalid("saved rotation"));
        }
        let tween = if s.field("running").bit()? {
            let t = s.field("tween").floats::<5>()?;
            if !(0.0..TAU).contains(&t[0])
                || (t[1] - t[0]).abs() > PI + 8. * f32::EPSILON
                || t[2] <= 0.
                || !(0.0..1.0).contains(&t[3])
                || t[4] <= 0.
            {
                return Err(Error::Invalid("saved rotation phase"));
            }
            Some(t)
        } else {
            None
        };
        let mut queue = VecDeque::new();
        let cmds = s.field("queue").as_array()?;
        if cmds.len() > 1024 {
            return Err(Error::Limit("saved rotation commands"));
        }
        for cmd in cmds {
            let c = cmd.floats::<3>()?;
            if !(0.0..TAU).contains(&c[0]) || c[1] <= 0. || c[2] <= 0. {
                return Err(Error::Invalid("saved rotation command"));
            }
            queue.push_back(c);
        }
        *self = Self {
            current,
            tween,
            queue,
        };
        Ok(())
    }
}
fn random(state: &mut [u32; 4]) -> f32 {
    let t = state[0] ^ (state[0] << 11);
    let n = t ^ (t >> 8) ^ state[3] ^ (state[3] >> 19);
    *state = [state[1], state[2], state[3], n];
    f32::from_bits(0x3f800000 | (n & 0x7fffff)) - 1.
}
#[derive(Clone, Debug)]
pub(crate) struct Wind {
    active: bool,
    request: [f32; 5],
    start: f32,
    goal: f32,
    speed: f32,
    timer: f32,
    pulses: Box<[Option<[f32; 2]>; 128]>,
    random: [u32; 4],
    advanced: bool,
}
impl Wind {
    pub fn new(seed: Option<u32>) -> Self {
        let seed = seed.unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as u32
        });
        Self {
            active: false,
            request: [0.; 5],
            start: 0.,
            goal: 0.,
            speed: 0.,
            timer: 0.,
            pulses: Box::new([None; 128]),
            random: [123456789, 362436069, 521288629, seed],
            advanced: false,
        }
    }
    pub fn start(&mut self, request: [f32; 5], scale: f32) -> Result<()> {
        let [mut start, mut goal, mut speed, low, high] = request;
        for v in request {
            finite(v)?;
        }
        if speed < 0. {
            std::mem::swap(&mut start, &mut goal);
            speed = -speed;
        }
        if start == goal || speed == 0. || (low == 0. && high == 0.) {
            self.stop();
            return Ok(());
        }
        if scale == 0. {
            return Err(Error::Invalid("PSB wind scale"));
        }
        let (a, b, v) = (
            finite(start / scale)?,
            finite(goal / scale)?,
            finite(speed / scale)?,
        );
        finite(low - high)?;
        if !self.active || self.request[0] != start || self.request[1] != goal {
            self.pulses.fill(None);
            self.start = a;
            self.goal = b;
        }
        self.speed = if self.goal - self.start >= 0. { v } else { -v };
        self.request = [start, goal, speed, low, high];
        self.timer = 0.;
        self.active = true;
        Ok(())
    }
    pub fn stop(&mut self) {
        self.active = false;
        self.pulses.fill(None);
    }
    pub fn assign(&mut self, source: &Self, scale: f32) -> Result<()> {
        self.request = source.request;
        self.start(source.request, scale)
    }
    pub fn advance(&mut self, mut frames: f32) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        while frames > 0. {
            let step = frames.min(1.1);
            self.timer += step;
            while self.timer >= 0. {
                self.timer -= 1.;
                self.advanced = true;
                if random(&mut self.random) >= 0.0625 {
                    continue;
                }
                if let Some(slot) = self.pulses.iter_mut().find(|p| p.is_none()) {
                    let [_, _, _, low, high] = self.request;
                    *slot = Some([
                        self.start,
                        finite(high + (low - high) * random(&mut self.random))?,
                    ]);
                }
            }
            for slot in self.pulses.iter_mut() {
                if let Some([center, _]) = slot {
                    *center = finite(*center + self.speed * step)?;
                    if (self.speed > 0. && *center > self.goal)
                        || (self.speed < 0. && *center < self.goal)
                    {
                        *slot = None;
                    }
                }
            }
            frames -= step;
        }
        Ok(())
    }
    pub fn at(&self, x: f32) -> Option<f32> {
        if !self.active {
            return None;
        }
        for &[center, power] in self.pulses.iter().flatten() {
            let radius = (power * 0.5) * 4.;
            if x > center - radius && x < center + radius {
                return Some(if self.speed >= 0. { power } else { -power });
            }
        }
        Some(0.)
    }
    pub fn state(&self) -> V {
        let mut out = Object::new();
        out.insert("on".into(), V::boolean(self.active));
        if self.request[2] != 0. {
            out.insert("request".into(), V::nums(self.request));
        }
        // V1 readers ignore additional dictionary keys. Save the local stream
        // so replaying a clone never consumes another player's random numbers.
        if self.advanced {
            out.insert(
                "rng".into(),
                V::Array(self.random.into_iter().map(V::num).collect()),
            );
        }
        if self.active {
            let [start, goal, _, low, high] = self.request;
            out.insert(
                "field".into(),
                V::nums([
                    start, goal, self.start, self.goal, self.speed, low, high, self.timer,
                ]),
            );
            let pulses = self
                .pulses
                .iter()
                .enumerate()
                .filter_map(|(i, p)| p.map(|[x, power]| V::nums([i as f32, x, power])));
            out.insert("pulses".into(), V::Array(pulses.collect()));
        }
        V::Object(out)
    }
    pub fn restore(&mut self, s: &V, scale: f32) -> Result<()> {
        self.active = s.field("on").bit()?;
        self.pulses.fill(None);
        self.request = [0.; 5];
        if self.active {
            let [a, b, x, y, speed, low, high, timer] = s.field("field").floats::<8>()?;
            if a == b || !(-1.0..=0.0).contains(&timer) {
                return Err(Error::Invalid("saved wind field"));
            }
            self.start = x;
            self.goal = y;
            self.speed = speed;
            self.timer = timer;
            self.request = [
                a,
                b,
                if s.get("request").is_none() {
                    finite(speed * scale)?.abs()
                } else {
                    0.
                },
                low,
                high,
            ];
            let rows = s.field("pulses").as_array()?;
            if rows.len() > 128 {
                return Err(Error::Limit("saved wind pulses"));
            }
            let mut prior = -1.;
            for row in rows {
                let [slot, x, power] = row.floats::<3>()?;
                if !(0.0..128.0).contains(&slot) || slot.trunc() != slot || slot <= prior {
                    return Err(Error::Invalid("saved wind pulse"));
                }
                self.pulses[slot as usize] = Some([x, power]);
                prior = slot;
            }
        }
        if let Some(req) = s.get("request") {
            let p = req.floats::<5>()?;
            if p[0] == p[1]
                || p[2] <= 0.
                || (p[3] == 0. && p[4] == 0.)
                || (self.active && [0, 1, 3, 4].iter().any(|i| self.request[*i] != p[*i]))
            {
                return Err(Error::Invalid("saved wind request"));
            }
            self.request = p;
        }
        if let Some(rng) = s.get("rng") {
            let a = rng.as_array()?;
            if a.len() != 4 {
                return Err(Error::Invalid("saved wind generator"));
            }
            for (word, n) in self.random.iter_mut().zip(a) {
                *word = n.uint(u32::MAX)?;
            }
            if self.random == [0; 4] {
                return Err(Error::Invalid("saved wind generator"));
            }
            self.advanced = true;
        }
        Ok(())
    }
}
impl Wind {
    pub fn sync(&mut self, src: &Self) {
        if src.active {
            *self.pulses = *src.pulses;
        } else if self.active {
            self.pulses.fill(None);
        }
        self.active = src.active;
        self.request = src.request;
        self.start = src.start;
        self.goal = src.goal;
        self.speed = src.speed;
        self.timer = src.timer;
        self.random = src.random;
        self.advanced = src.advanced;
    }
}
impl Rotation {
    pub fn sync(&mut self, src: &Self) {
        self.current = src.current;
        self.tween = src.tween;
        self.queue.clear();
        self.queue.extend(src.queue.iter().copied());
    }
}
