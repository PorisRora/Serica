// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{finite, Error, Result, Value as V};
use std::collections::{BTreeMap, VecDeque};

pub(crate) type Channels = BTreeMap<String, Transition>;
pub(crate) fn one(v: f32) -> [f32; 4] {
    [v, 0., 0., 0.]
}
pub fn controller_exponent(easing: f32) -> Result<f32> {
    finite(easing)?;
    let n = if easing >= 0. {
        1. + easing
    } else {
        1. / (1. - easing)
    };
    if n < f32::MIN_POSITIVE {
        return Err(Error::Invalid("motion easing exponent"));
    }
    finite(n)
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Command {
    pub target: [f32; 4],
    pub duration: f32,
    pub exponent: f32,
}
impl Command {
    pub fn eased(target: [f32; 4], duration: f32, easing: f32) -> Result<Self> {
        finite(easing)?;
        finite(duration)?;
        let exponent = if duration > 0. {
            controller_exponent(easing)?
        } else {
            1.
        };
        Ok(Self {
            target,
            duration,
            exponent,
        })
    }
    pub(crate) fn scalar(value: f32, duration: f32, easing: f32) -> Result<Self> {
        Self::eased(one(finite(value)?), duration, easing)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Transition {
    dimension: usize,
    running: bool,
    pub(crate) current: [f32; 4],
    start: [f32; 4],
    target: [f32; 4],
    progress: f32,
    inverse: f32,
    exponent: f32,
    queue: VecDeque<Command>,
}
impl Default for Transition {
    fn default() -> Self {
        Self::scalar(0.)
    }
}
impl Transition {
    pub fn new(dimension: usize, current: [f32; 4]) -> Result<Self> {
        if !(1..=4).contains(&dimension) {
            return Err(Error::Invalid("motion transition dimension"));
        }
        for &v in &current {
            finite(v)?;
        }
        Ok(Self::with_values(dimension, current))
    }
    pub(crate) fn with_values(dimension: usize, current: [f32; 4]) -> Self {
        Self {
            dimension,
            current,
            running: false,
            start: [0.; 4],
            target: [0.; 4],
            progress: 0.,
            inverse: 0.,
            exponent: 1.,
            queue: VecDeque::new(),
        }
    }
    pub(crate) fn scalar(v: f32) -> Self {
        Self::with_values(1, one(v))
    }
    pub fn dimension(&self) -> usize {
        self.dimension
    }
    pub fn values(&self) -> [f32; 4] {
        self.current
    }
    pub fn get(&self) -> f32 {
        self.current[0]
    }
    pub fn animating(&self) -> bool {
        self.running || !self.queue.is_empty()
    }
    pub fn queued_commands(&self) -> usize {
        self.queue.len()
    }
    pub fn set(&mut self, value: f32, duration: f32, easing: f32, append: bool) -> Result<()> {
        self.set_command(Command::scalar(value, duration, easing)?, append)
    }
    pub(crate) fn immediate(&mut self, value: f32) {
        self.running = false;
        self.queue.clear();
        self.current[0] = value;
    }
    pub fn set_command(&mut self, command: Command, append: bool) -> Result<()> {
        self.submit(command, append, false)
    }
    pub(crate) fn submit(&mut self, c: Command, append: bool, scalar_equality: bool) -> Result<()> {
        let n = self.dimension;
        for &v in &c.target[..n] {
            finite(v)?;
        }
        finite(c.duration)?;
        finite(c.exponent)?;
        if c.duration <= 0. {
            self.queue.clear();
            self.running = false;
            self.current[..n].copy_from_slice(&c.target[..n]);
            return Ok(());
        }
        if c.exponent <= 0. {
            return Err(Error::Invalid("motion transition exponent"));
        }
        if !append && self.running {
            let same = if scalar_equality {
                c.target[0] == self.target[0]
            } else {
                (0..n).all(|i| c.target[i].to_bits() == self.target[i].to_bits())
            };
            if same && finite((1. - self.progress) / self.inverse)? < c.duration {
                return Ok(());
            }
        }
        finite(1. / c.duration)?;
        if append && self.queue.len() >= 1024 {
            return Err(Error::Limit("motion command queue"));
        }
        if !append {
            self.running = false;
            self.queue.clear();
        }
        self.queue.push_back(c);
        Ok(())
    }
    pub fn process(&mut self, delta: f32) -> Result<()> {
        finite(delta)?;
        let n = self.dimension;
        loop {
            if !self.running {
                let Some(c) = self.queue.pop_front() else {
                    return Ok(());
                };
                self.start[..n].copy_from_slice(&self.current[..n]);
                self.target[..n].copy_from_slice(&c.target[..n]);
                self.inverse = finite(1. / c.duration)?;
                self.progress = 0.;
                self.running = true;
                self.exponent = c.exponent;
            }
            let phase = finite(self.progress + self.inverse * delta)?;
            if phase - 1. >= -0.0001f32 {
                self.progress = 1.;
                self.current[..n].copy_from_slice(&self.target[..n]);
                self.running = false;
                // A newly admitted command receives the whole original delta.
                continue;
            }
            let w = finite(phase.powf(self.exponent))?;
            let mut next = self.current;
            for (i, dst) in next.iter_mut().enumerate().take(n) {
                *dst = finite(self.start[i] + w * (self.target[i] - self.start[i]))?;
            }
            self.progress = phase;
            self.current = next;
            return Ok(());
        }
    }
    pub fn skip(&mut self) {
        let terminal = self
            .queue
            .back()
            .map(|c| c.target)
            .or_else(|| self.running.then_some(self.target));
        if let Some(v) = terminal {
            self.current[..self.dimension].copy_from_slice(&v[..self.dimension]);
            self.running = false;
            self.queue.clear();
        }
    }
    pub fn state(&self) -> V {
        let commands = self
            .queue
            .iter()
            .map(|c| {
                V::dict([
                    ("target", V::nums(c.target)),
                    ("duration", V::num(c.duration)),
                    ("exponent", V::num(c.exponent)),
                ])
            })
            .collect();
        V::dict([
            ("dimension", V::num(self.dimension as u32)),
            ("state", V::boolean(self.running)),
            ("current", V::nums(self.current)),
            ("start", V::nums(self.start)),
            ("target", V::nums(self.target)),
            ("progress", V::num(self.progress)),
            ("inverse", V::num(self.inverse)),
            ("exponent", V::num(self.exponent)),
            ("queue", V::Array(commands)),
        ])
    }
    pub fn from_state(v: &V, dimension: usize) -> Result<Self> {
        let n = v.field("dimension").uint(4)? as usize;
        if n == 0 || n != dimension {
            return Err(Error::Invalid("saved motion transition dimension"));
        }
        let mut out = Self {
            dimension: n,
            running: v.field("state").bit()?,
            current: v.field("current").floats()?,
            start: v.field("start").floats()?,
            target: v.field("target").floats()?,
            progress: v.field("progress").finite()?,
            inverse: v.field("inverse").finite()?,
            exponent: v.field("exponent").finite()?,
            queue: VecDeque::new(),
        };
        if out.running
            && (!(0.0..1.0).contains(&out.progress) || out.inverse <= 0. || out.exponent <= 0.)
        {
            return Err(Error::Invalid("saved motion transition phase"));
        }
        let queue = v.field("queue").as_array()?;
        if queue.len() > 1024 {
            return Err(Error::Limit("saved motion command queue"));
        }
        for cmd in queue {
            let c = Command {
                target: cmd.field("target").floats()?,
                duration: cmd.field("duration").finite()?,
                exponent: cmd.field("exponent").finite()?,
            };
            if c.duration <= 0. || c.exponent <= 0. {
                return Err(Error::Invalid("saved motion command"));
            }
            finite(1. / c.duration)?;
            out.queue.push_back(c);
        }
        Ok(out)
    }
}
/// Copy the unchanged prefix in one ordered walk. A new receiver or restored
/// key set switches only the remaining suffix to keyed lookup.
pub(crate) fn sync_prefix<K: Eq, T, S>(
    to: &mut BTreeMap<K, T>,
    from: &BTreeMap<K, S>,
    mut copy: impl FnMut(&mut T, &S),
) -> usize {
    let mut count = 0;
    for ((key, dst), (name, src)) in to.iter_mut().zip(from) {
        if key != name {
            break;
        }
        copy(dst, src);
        count += 1;
    }
    count
}
pub(crate) fn sync_map<K: Ord + Clone, T: Clone>(
    to: &mut BTreeMap<K, T>,
    from: &BTreeMap<K, T>,
    mut copy: impl FnMut(&mut T, &T),
) {
    if to.is_empty() && !from.is_empty() {
        to.clone_from(from);
        return;
    }
    let copied = sync_prefix(to, from, &mut copy);
    if copied < to.len() {
        to.retain(|key, _| from.contains_key(key));
    }
    if copied < from.len() {
        for (key, value) in from.iter().skip(copied) {
            if let Some(dst) = to.get_mut(key) {
                copy(dst, value);
            } else {
                to.insert(key.clone(), value.clone());
            }
        }
    }
}
pub(crate) fn sync_scalars(to: &mut BTreeMap<String, f32>, from: &BTreeMap<String, f32>) {
    sync_map(to, from, |a, b| *a = *b);
}
impl Transition {
    pub(crate) fn sync(&mut self, from: &Self) {
        self.dimension = from.dimension;
        self.running = from.running;
        self.current = from.current;
        self.start = from.start;
        self.target = from.target;
        self.progress = from.progress;
        self.inverse = from.inverse;
        self.exponent = from.exponent;
        self.queue.clear();
        self.queue.extend(from.queue.iter().copied());
    }
}
