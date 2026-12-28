// SPDX-License-Identifier: GPL-3.0-or-later
//! The eye and brow graphs link disjoint ranges. Crossing a junction costs
//! zero frames. Authored order decides between equal paths.
use crate::{finite, Command, Error, Result, Value as V};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
};

type Segment = [f32; 2];
fn key(v: f32) -> u32 {
    if v == 0. {
        0
    } else {
        v.to_bits()
    }
}
#[derive(Debug, Default)]
struct Layout {
    initial: f32,
    edges: Vec<Segment>,
    nodes: Vec<Vec<f32>>,
    junctions: BTreeMap<u32, usize>,
}
impl Layout {
    fn read(row: &V) -> Result<Self> {
        let mut layout = Self::default();
        if let Some(v) = row.get("beginFrame") {
            layout.initial = v.finite()?.trunc();
        }
        for name in ["edge", "node"] {
            let values = row.field(name);
            if values.is_null() {
                continue;
            }
            let a = values.as_array()?;
            if a.len() > 4096 {
                return Err(Error::Limit("expression layout"));
            }
            let mut remaining = 65536usize;
            for entry in a {
                let values = entry.as_array()?;
                if name == "edge" {
                    let [start, end, ..] = values else {
                        return Err(Error::Invalid("expression edge"));
                    };
                    layout.edges.push([start.finite()?, end.finite()?]);
                } else {
                    remaining = remaining
                        .checked_sub(values.len())
                        .ok_or(Error::Limit("expression nodes"))?;
                    let points = values.iter().map(V::finite).collect::<Result<Vec<_>>>()?;
                    for p in &points {
                        layout
                            .junctions
                            .entry(key(*p))
                            .or_insert(layout.nodes.len());
                    }
                    layout.nodes.push(points);
                }
            }
        }
        Ok(layout)
    }
    fn edge(&self, v: f32) -> Option<usize> {
        self.edges.iter().position(|[l, r]| *l <= v && v <= *r)
    }
    fn route(&self, from: f32, target: f32) -> Result<(VecDeque<Segment>, f32)> {
        let mut best = 99999f32;
        let mut chosen = VecDeque::new();
        let mut path = Vec::<Segment>::new();
        let mut passed = BTreeSet::new();
        let (mut at, mut cost, mut right, mut candidates) = (from, 0f32, true, 0usize);
        let destination = self.edge(target);
        let mut work = 0;
        while let (Some(cur), Some(dest)) = (self.edge(at), destination) {
            work += 1;
            if work > 65536 {
                return Err(Error::Limit("expression graph search"));
            }
            let edge = self.edges[cur];
            if cur == dest {
                let length = cost + (target - at).abs();
                if length < best {
                    best = length;
                    chosen = path.iter().copied().collect();
                    chosen.push_back([at, target]);
                }
                candidates += 1;
                if candidates == 10 || path.is_empty() {
                    break;
                }
                passed.remove(&key(edge[0]));
                passed.remove(&key(edge[1]));
                path.clear();
                cost = 0.;
                at = from;
                right = true;
                continue;
            }
            let next = |group: &[f32], used: &BTreeSet<u32>| {
                group
                    .iter()
                    .copied()
                    .find(|p| !used.contains(&key(*p)))
                    .unwrap_or(-1.)
            };
            let mut departure = edge[right as usize];
            let mut arrival = -1.;
            if let Some(&idx) = self.junctions.get(&key(departure)) {
                passed.insert(key(departure));
                arrival = next(&self.nodes[idx], &passed);
            }
            if arrival == -1. {
                if let Some([start, end]) = path.pop() {
                    at = start;
                    cost -= (end - start).abs();
                    continue;
                }
                if right {
                    right = false;
                    continue;
                }
                let Some(group) = self
                    .nodes
                    .iter()
                    .find(|g| g.iter().any(|p| *p >= edge[0] && *p <= edge[1]))
                else {
                    break;
                };
                departure = next(group, &passed);
                passed.insert(key(departure));
                arrival = next(group, &passed);
                if arrival == -1. {
                    break;
                }
            }
            passed.insert(key(arrival));
            path.push([at, departure]);
            cost += (departure - at).abs();
            at = arrival;
        }
        if chosen.is_empty() {
            chosen.push_back([target, target]);
            best = 0.;
        }
        Ok((chosen, best))
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Graph {
    layout: Arc<Layout>,
    pending: VecDeque<[f32; 3]>,
    segments: VecDeque<Segment>,
    total: f32,
    travelled: f32,
    rate: f32,
    exponent: f32,
    on_segment: bool,
}
impl Graph {
    pub fn new(row: &V) -> Result<Self> {
        Ok(Self {
            layout: Arc::new(Layout::read(row)?),
            pending: VecDeque::new(),
            segments: VecDeque::new(),
            total: 0.,
            travelled: 0.,
            rate: 0.,
            exponent: 1.,
            on_segment: false,
        })
    }
    pub fn initial(&self) -> f32 {
        self.layout.initial
    }
    pub fn running(&self) -> bool {
        !self.pending.is_empty() || !self.segments.is_empty()
    }
    fn clear(&mut self) {
        self.pending.clear();
        self.segments.clear();
        self.on_segment = false;
    }
    pub fn command(&mut self, value: f32, c: Command, append: bool) -> Result<f32> {
        let target = c.target[0];
        if c.duration <= 0. {
            self.clear();
            return Ok(target);
        }
        if !append && self.on_segment && self.segments.back().is_some_and(|v| v[1] == target) {
            let remaining =
                (1. - (self.travelled / self.total).powf(1. / self.exponent)) / self.rate;
            if remaining < c.duration {
                return Ok(value);
            }
        }
        finite(1. / c.duration)?;
        if append && self.pending.len() >= 1024 {
            return Err(Error::Limit("expression queue"));
        }
        if !append {
            self.clear();
        }
        self.pending.push_back([target, c.duration, c.exponent]);
        Ok(value)
    }
    pub fn process(&mut self, mut value: f32, frames: f32) -> Result<f32> {
        let (mut projected, mut reuse) = (0., false);
        while self.running() {
            if self.segments.is_empty() {
                let Some([target, duration, exponent]) = self.pending.pop_front() else {
                    break;
                };
                (self.segments, self.total) = self.layout.route(value, target)?;
                self.travelled = 0.;
                self.exponent = exponent;
                self.rate = 1. / duration;
                reuse = false;
            }
            let Some(&[start, end]) = self.segments.front() else {
                break;
            };
            if !self.on_segment {
                value = start;
                if start == end {
                    self.segments.pop_front();
                    continue;
                }
                self.on_segment = true;
            }
            let dir = if end >= start { 1. } else { -1. };
            let inverse = 1. / self.exponent;
            if !reuse {
                projected = self.total
                    * ((self.travelled / self.total).powf(inverse) + self.rate * frames)
                        .powf(self.exponent);
            }
            let delta = projected - self.travelled;
            let sample = finite(value + dir * delta)?;
            if dir * (sample - end) < -0.0001 {
                self.travelled += delta;
                return Ok(sample);
            }
            let reentry = self.travelled + dir * (end - sample);
            if reuse
                || (reentry < 0.
                    && self.exponent != 1.
                    && (inverse != inverse.trunc()
                        || (reentry / self.total).powf(inverse) + self.rate * frames < 0.)
                    && self.segments.iter().skip(1).any(|e| e[0] != e[1]))
            {
                self.travelled += (end - value).abs();
                projected = projected.max(self.travelled);
                reuse = true;
            } else {
                self.travelled = reentry;
            }
            value = end;
            self.segments.pop_front();
            self.on_segment = false;
        }
        Ok(value)
    }
    pub fn skip(&mut self, value: f32) -> f32 {
        let end = self
            .pending
            .back()
            .map(|p| p[0])
            .or_else(|| self.segments.back().map(|s| s[1]));
        self.clear();
        end.unwrap_or(value)
    }
    pub fn assign(&mut self, source: &Self) {
        self.pending.clear();
        self.pending.extend(source.pending.iter().copied());
        self.segments.clear();
        self.segments.extend(source.segments.iter().copied());
        self.total = source.total;
        self.travelled = source.travelled;
        self.rate = source.rate;
        self.exponent = source.exponent;
        self.on_segment = source.on_segment;
    }
    pub fn state(&self) -> V {
        V::dict([
            (
                "commands",
                V::Array(self.pending.iter().copied().map(V::nums).collect()),
            ),
            (
                "segments",
                V::Array(self.segments.iter().copied().map(V::nums).collect()),
            ),
            ("total", V::num(self.total)),
            ("travelled", V::num(self.travelled)),
            ("rate", V::num(self.rate)),
            ("exponent", V::num(self.exponent)),
            ("on_segment", V::boolean(self.on_segment)),
        ])
    }
    pub fn restore(&mut self, v: &V) -> Result<()> {
        let commands = v.field("commands").as_array()?;
        let segments = v.field("segments").as_array()?;
        if commands.len() > 1024 || segments.len() > 65536 {
            return Err(Error::Limit("saved expression layout"));
        }
        self.clear();
        for cmd in commands {
            let c = cmd.floats::<3>()?;
            if c[1] <= 0. || c[2] <= 0. {
                return Err(Error::Invalid("saved expression command"));
            }
            finite(1. / c[1])?;
            self.pending.push_back(c);
        }
        for seg in segments {
            self.segments.push_back(seg.floats()?);
        }
        self.total = v.field("total").finite()?;
        self.travelled = v.field("travelled").finite()?;
        self.rate = v.field("rate").finite()?;
        self.exponent = v.field("exponent").finite()?;
        self.on_segment = v.field("on_segment").bit()?;
        let valid = match self.segments.front() {
            None => !self.on_segment,
            Some(s) => self.on_segment && self.rate > 0. && self.total > 0. && s[0] != s[1],
        };
        if !valid || self.total < 0. || self.rate < 0. || self.exponent <= 0. {
            return Err(Error::Invalid("saved expression phase"));
        }
        Ok(())
    }
}
