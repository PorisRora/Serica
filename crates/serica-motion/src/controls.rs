// SPDX-License-Identifier: GPL-3.0-or-later
use crate::value::control_scalar;
use crate::{
    finite,
    transition::{one, Channels},
    valid_name, Command, Error, Result, Transition, Value as V,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

fn label(row: &V) -> Result<&str> {
    let s = valid_name(row.field("label").as_str()?)?;
    if s.is_empty() {
        return Err(Error::Invalid("empty PSB control label"));
    }
    Ok(s)
}
fn list(items: &V, max: usize) -> Result<&[V]> {
    if items.is_null() {
        return Ok(&[]);
    }
    let a = items.as_array()?;
    if a.len() > max {
        return Err(Error::Limit("PSB control entries"));
    }
    Ok(a)
}

#[derive(Clone, Debug)]
struct Mouth {
    name: String,
    talk_name: String,
    form: i32,
    talk: Transition,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Mouths {
    pairs: Vec<Mouth>,
    lookup: BTreeMap<String, usize>,
}
impl Mouths {
    pub fn new(definitions: &V) -> Result<Self> {
        let mut out = Self::default();
        for row in list(definitions, 4096)? {
            if control_scalar(row.field("enabled"))? == 0. {
                continue;
            }
            let name = label(row)?;
            let talk_name = match row.field("talkLabel") {
                V::Null => "",
                v => valid_name(v.as_str()?)?,
            };
            let form = match row.field("beginFrame") {
                V::Bool(b) => i32::from(*b),
                V::Int(n) => *n as i32,
                V::Real(n) => *n as i32,
                _ => 0,
            };
            let idx = out.pairs.len();
            out.lookup.entry(name.to_owned()).or_insert(idx);
            if !talk_name.is_empty() {
                out.lookup.entry(talk_name.to_owned()).or_insert(idx);
            }
            out.pairs.push(Mouth {
                name: name.to_owned(),
                talk_name: talk_name.to_owned(),
                form,
                talk: Transition::default(),
            });
        }
        Ok(out)
    }
    pub fn empty(&self) -> bool {
        self.pairs.is_empty()
    }
    pub fn command(&mut self, name: &str, c: Command, append: bool) -> Result<()> {
        let idx = *self
            .lookup
            .get(name)
            .ok_or(Error::Invalid("PSB mouth receiver"))?;
        let pair = &mut self.pairs[idx];
        if name == pair.name {
            pair.form = c.target[0] as i32;
        } else {
            pair.talk.submit(c, append, true)?;
        }
        Ok(())
    }
    pub fn animating(&self, owns: impl Fn(&str) -> bool) -> bool {
        self.pairs
            .iter()
            .any(|p| p.talk.animating() && !owns(&p.name) && !owns(&p.talk_name))
    }
    pub fn process(&mut self, frames: f32) -> Result<()> {
        for p in &mut self.pairs {
            if p.talk.animating() {
                p.talk.process(frames)?;
            }
        }
        Ok(())
    }
    pub fn publish(&self, out: &mut BTreeMap<String, f32>) {
        for p in &self.pairs {
            out.insert(p.name.clone(), p.form as f32);
            if !p.talk_name.is_empty() {
                out.insert(p.talk_name.clone(), p.talk.get());
            }
        }
    }
    pub fn skip(&mut self) {
        for p in &mut self.pairs {
            p.talk.skip();
        }
    }
    pub fn assign(&mut self, source: &Self) {
        for p in &source.pairs {
            if let Some(dest) = self.pairs.iter_mut().find(|d| d.name == p.name) {
                dest.form = p.form;
                dest.talk = p.talk.clone();
            }
        }
    }
    pub fn state(&self) -> V {
        V::Array(
            self.pairs
                .iter()
                .map(|p| {
                    V::dict([
                        ("label", V::String(p.name.clone())),
                        ("talkLabel", V::String(p.talk_name.clone())),
                        ("form", V::num(p.form)),
                        ("talk", p.talk.state()),
                    ])
                })
                .collect(),
        )
    }
    pub fn restore(&mut self, saved: &V) -> Result<()> {
        let a = saved.as_array()?;
        if a.len() != self.pairs.len() {
            return Err(Error::Invalid("saved PSB mouths"));
        }
        for (row, p) in a.iter().zip(&mut self.pairs) {
            if label(row)? != p.name || row.field("talkLabel").as_str()? != p.talk_name {
                return Err(Error::Invalid("saved mouth binding"));
            }
            p.form = row.field("form").signed()?;
            p.talk = Transition::from_state(row.field("talk"), 1)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct Orbit {
    name: String,
    interval: f32,
    phase: f32,
    first: bool,
    tween: bool,
    frames: Arc<[f32]>,
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Orbits(Vec<Orbit>);
impl Orbits {
    pub fn new(defs: &V) -> Result<Self> {
        let mut out = Self::default();
        let mut left = 65536usize;
        for row in list(defs, 4096)? {
            if control_scalar(row.field("enabled"))? == 0. {
                continue;
            }
            let a = list(row.field("orbitFrameList"), left)?;
            let interval = control_scalar(row.field("interval"))?;
            if interval <= 0. || a.is_empty() {
                return Err(Error::Invalid("PSB orbit interval"));
            }
            left -= a.len();
            let frames = a.iter().map(control_scalar).collect::<Result<Vec<_>>>()?;
            out.0.push(Orbit {
                name: label(row)?.to_owned(),
                interval,
                phase: 0.,
                first: true,
                tween: control_scalar(row.field("tween"))? != 0.,
                frames: frames.into(),
            });
        }
        Ok(out)
    }
    pub fn empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn advance(
        &mut self,
        delta: f32,
        mut write: impl FnMut(&str, f32, f32) -> Result<()>,
    ) -> Result<()> {
        for o in &mut self.0 {
            let n = o.frames.len() as f32;
            let interval = o.interval;
            let index = |phase: f32| -> Result<usize> {
                let scaled = finite(phase * n / interval)?;
                if scaled < 0. {
                    return Err(Error::Invalid("PSB orbit phase"));
                }
                Ok(scaled.min(n - 1.) as usize)
            };
            let i = if o.first {
                o.phase = 0.;
                o.first = false;
                0
            } else {
                let previous = index(o.phase)?;
                o.phase = (o.phase + delta) % interval;
                let next = index(o.phase)?;
                if previous == next {
                    continue;
                }
                next
            };
            let duration = if o.tween {
                (interval / n) * (i + 1) as f32 - o.phase
            } else {
                0.
            };
            write(&o.name, o.frames[i], duration)?;
        }
        Ok(())
    }
    pub fn state(&self) -> V {
        V::Array(
            self.0
                .iter()
                .map(|o| {
                    V::dict([
                        ("enabled", V::num(1)),
                        ("label", V::String(o.name.clone())),
                        ("interval", V::num(o.interval)),
                        ("tween", V::boolean(o.tween)),
                        ("first", V::boolean(o.first)),
                        ("phase", V::num(o.phase)),
                        (
                            "orbitFrameList",
                            V::Array(o.frames.iter().copied().map(V::num).collect()),
                        ),
                    ])
                })
                .collect(),
        )
    }
    pub fn restore(&mut self, saved: &V) -> Result<()> {
        let mut staged = Self::new(saved)?;
        let rows = saved.as_array()?;
        if staged.0.len() != rows.len() {
            return Err(Error::Invalid("saved orbit list"));
        }
        for (o, row) in staged.0.iter_mut().zip(rows) {
            o.first = row.field("first").bit()?;
            o.phase = row.field("phase").finite()?;
            if o.phase < 0. || o.phase >= o.interval || (o.first && o.phase != 0.) {
                return Err(Error::Invalid("saved orbit phase"));
            }
        }
        *self = staged;
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct OptionTarget {
    receiver: String,
    off: f32,
    on: f32,
}
#[derive(Clone, Debug, Default)]
struct Playback {
    value: i32,
    rate: f32,
    phase: f32,
    running: bool,
    pending: VecDeque<(i32, f32, f32)>,
}
#[derive(Clone, Debug)]
struct Selector {
    name: String,
    options: Arc<[OptionTarget]>,
    play: Playback,
}
impl Selector {
    fn select(
        &mut self,
        value: i32,
        duration: f32,
        exponent: f32,
        channels: &mut Channels,
    ) -> Result<()> {
        self.play.value = value;
        for (i, opt) in self.options.iter().enumerate() {
            if opt.receiver.is_empty() {
                continue;
            }
            let child = channels
                .get_mut(&opt.receiver)
                .ok_or(Error::Invalid("selector option"))?;
            let target = if value == i as i32 { opt.on } else { opt.off };
            child.process(0.)?;
            let sample = child.get();
            if !child.animating() && (sample - target).abs() < f32::EPSILON {
                continue;
            }
            let span = opt.on - opt.off;
            let frames = if duration > 0. && span != 0. {
                ((sample - target) / span).abs() * duration
            } else {
                0.
            };
            child.set_command(
                Command {
                    target: one(target),
                    duration: frames,
                    exponent,
                },
                false,
            )?;
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Selectors {
    items: Vec<Selector>,
    lookup: BTreeMap<String, usize>,
    owned: BTreeSet<String>,
}
impl Selectors {
    pub fn new(defs: &V, transitions: &BTreeSet<String>, channels: &mut Channels) -> Result<Self> {
        let mut out = Self::default();
        let mut left = 65536usize;
        for row in list(defs, 4096)? {
            if control_scalar(row.field("enabled"))? == 0. {
                continue;
            }
            let name = label(row)?.to_owned();
            let options = list(row.field("optionList"), left)?;
            left -= options.len();
            let mut targets = Vec::new();
            for entry in options {
                let key = label(entry)?;
                let receiver = if transitions.contains(key) {
                    out.owned.insert(key.to_owned());
                    key.to_owned()
                } else {
                    String::new()
                };
                targets.push(OptionTarget {
                    receiver,
                    off: control_scalar(entry.field("offValue"))?,
                    on: control_scalar(entry.field("onValue"))?,
                });
            }
            let mut item = Selector {
                name,
                options: targets.into(),
                play: Playback::default(),
            };
            item.select(0, 0., 1., channels)?;
            out.lookup
                .entry(item.name.clone())
                .or_insert(out.items.len());
            out.items.push(item);
        }
        Ok(out)
    }
    pub fn empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn owns(&self, key: &str) -> bool {
        self.owned.contains(key)
    }
    pub fn animating(&self, key: &str) -> bool {
        self.lookup.get(key).is_some_and(|&i| {
            let p = &self.items[i].play;
            p.running || !p.pending.is_empty()
        })
    }
    pub fn command(
        &mut self,
        key: &str,
        c: Command,
        append: bool,
        channels: &mut Channels,
    ) -> Result<()> {
        let Some(&i) = self.lookup.get(key) else {
            return Ok(());
        };
        let item = &mut self.items[i];
        let idx = c.target[0] as i32;
        if c.duration > 0. {
            finite(1. / c.duration)?;
        }
        if !append || c.duration <= 0. {
            item.play.pending.clear();
            item.play.running = false;
        }
        if c.duration <= 0. {
            return item.select(idx, 0., 1., channels);
        }
        if item.play.pending.len() >= 1024 {
            return Err(Error::Limit("selector commands"));
        }
        item.play.pending.push_back((idx, c.duration, c.exponent));
        Ok(())
    }
    pub fn process(&mut self, frames: f32, channels: &mut Channels) -> Result<()> {
        for item in &mut self.items {
            while item.play.running || !item.play.pending.is_empty() {
                if !item.play.running {
                    let Some((idx, duration, exponent)) = item.play.pending.pop_front() else {
                        break;
                    };
                    item.select(idx, duration, exponent, channels)?;
                    item.play.rate = 1. / duration;
                    item.play.phase = 0.;
                    item.play.running = true;
                }
                item.play.phase += frames * item.play.rate;
                if item.play.phase - 1. < -0.0001 {
                    break;
                }
                item.play.phase = 1.;
                item.play.running = false;
            }
            channels
                .get_mut(&item.name)
                .ok_or(Error::Invalid("PSB selector label"))?
                .immediate(item.play.value as f32);
        }
        Ok(())
    }
    pub fn skip(&mut self, channels: &mut Channels) -> Result<()> {
        for item in &mut self.items {
            if item.play.running || !item.play.pending.is_empty() {
                let value = item
                    .play
                    .pending
                    .back()
                    .map(|v| v.0)
                    .unwrap_or(item.play.value);
                item.select(value, 0., 1., channels)?;
                item.play.pending.clear();
                item.play.running = false;
            }
        }
        Ok(())
    }
    pub fn assign(&mut self, source: &Self) {
        for item in &mut self.items {
            if let Some(&idx) = source.lookup.get(&item.name) {
                item.play = source.items[idx].play.clone();
            }
        }
    }
    pub fn state(&self) -> V {
        V::Array(
            self.items
                .iter()
                .map(|item| {
                    let p = &item.play;
                    let cmds = p
                        .pending
                        .iter()
                        .map(|&(idx, d, e)| V::Array(vec![V::num(idx), V::num(d), V::num(e)]))
                        .collect();
                    V::dict([
                        ("label", V::String(item.name.clone())),
                        ("value", V::num(p.value)),
                        ("running", V::boolean(p.running)),
                        ("rate", V::num(p.rate)),
                        ("phase", V::num(p.phase)),
                        ("queue", V::Array(cmds)),
                    ])
                })
                .collect(),
        )
    }
    pub fn restore(&mut self, saved: &V) -> Result<()> {
        let rows = saved.as_array()?;
        if rows.len() != self.items.len() {
            return Err(Error::Invalid("saved selector count"));
        }
        for (item, row) in self.items.iter_mut().zip(rows) {
            if label(row)? != item.name {
                return Err(Error::Invalid("saved selector binding"));
            }
            let mut p = Playback {
                value: row.field("value").signed()?,
                running: row.field("running").bit()?,
                rate: row.field("rate").finite()?,
                phase: row.field("phase").finite()?,
                pending: VecDeque::new(),
            };
            if !(0.0..=1.0).contains(&p.phase)
                || p.rate < 0.
                || (p.running && (p.phase >= 1. || p.rate == 0.))
            {
                return Err(Error::Invalid("saved selector phase"));
            }
            let queue = row.field("queue").as_array()?;
            if queue.len() > 1024 {
                return Err(Error::Limit("saved selector commands"));
            }
            for cmd in queue {
                let [idx, d, e] = cmd.as_array()? else {
                    return Err(Error::Invalid("saved selector tuple"));
                };
                let (d, e) = (d.finite()?, e.finite()?);
                if d <= 0. || e <= 0. {
                    return Err(Error::Invalid("saved selector command"));
                }
                finite(1. / d)?;
                p.pending.push_back((idx.signed()?, d, e));
            }
            item.play = p;
        }
        Ok(())
    }
}
impl Mouths {
    pub fn sync(&mut self, src: &Self) {
        for (a, b) in self.pairs.iter_mut().zip(&src.pairs) {
            a.form = b.form;
            a.talk.sync(&b.talk);
        }
    }
}
impl Selectors {
    pub fn sync(&mut self, src: &Self) {
        for (a, b) in self.items.iter_mut().zip(&src.items) {
            a.play.value = b.play.value;
            a.play.rate = b.play.rate;
            a.play.phase = b.play.phase;
            a.play.running = b.play.running;
            a.play.pending.clear();
            a.play.pending.extend(b.play.pending.iter().copied());
        }
    }
}
impl Orbits {
    pub fn sync(&mut self, src: &Self) {
        // AssignState can replace even the authored orbit definitions.
        if self.0.len() != src.0.len()
            || !self
                .0
                .iter()
                .zip(&src.0)
                .all(|(a, b)| Arc::ptr_eq(&a.frames, &b.frames))
        {
            *self = src.clone();
            return;
        }
        for (a, b) in self.0.iter_mut().zip(&src.0) {
            a.phase = b.phase;
            a.first = b.first;
        }
    }
}
