// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

/// Only full-width printable ASCII folds. Japanese punctuation and labels
/// outside that block retain their authored spelling for snapshots.
pub fn timeline_key(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '！'..='～' => (c as u32 - 0xfee0) as u8 as char,
            _ => c,
        })
        .collect()
}
#[derive(Clone, Debug)]
pub(super) struct Playing {
    pub idx: usize,
    pub differential: bool,
    pub fading: bool,
    pub passed: bool,
    pub loop_cued: bool,
    pub skip_instant: bool,
    pub weight: Transition,
    pub offsets: Channels,
    pub frame: f32,
    pub end: f32,
    pub cursors: Vec<usize>,
}
impl Playing {
    pub fn new(idx: usize, flags: u32) -> Self {
        Self {
            idx,
            differential: flags & 2 != 0,
            skip_instant: flags & 4 != 0,
            fading: false,
            passed: false,
            loop_cued: false,
            weight: Transition::scalar(1.),
            offsets: Channels::new(),
            frame: 0.,
            end: 0.,
            cursors: vec![],
        }
    }
    pub fn flags(&self) -> u32 {
        u32::from(self.differential) * 2 + u32::from(self.passed || self.skip_instant) * 4
    }
    fn tick(&mut self, delta: f32, samples: &mut [Option<f32>]) -> Result<()> {
        if self.differential {
            for c in self.offsets.values_mut() {
                c.process(delta)?;
            }
        }
        // Absolute tracks own their channels directly, but their fade and
        // stop requests still have a clock. Never leave a pending weight
        // blocking isAnimating() for the lifetime of a looping track.
        if delta > 0. {
            self.weight.process(delta)?;
            samples[self.idx] = Some(self.weight.get());
        }
        Ok(())
    }
}
fn data(key: &VariableKey) -> Result<(f32, f32)> {
    let v = key.content.unwrap_or_default();
    Ok((finite(v.value as f32)?, finite(v.easing as f32)?))
}
impl Player {
    pub(super) fn timeline_index(&self, key: &str) -> Option<usize> {
        self.layout.timelines.get(key).copied().or_else(|| {
            if key.chars().any(|c| ('！'..='～').contains(&c)) {
                self.layout.timelines.get(&timeline_key(key)).copied()
            } else {
                None
            }
        })
    }
    pub(super) fn timeline(&self, idx: usize) -> &Timeline {
        &self.model.primary_archive().timelines[idx]
    }
    fn playing_index(&self, name: &str) -> Option<usize> {
        let idx = self.timeline_index(name)?;
        self.active.iter().position(|p| p.idx == idx)
    }
    pub fn count_playing_timelines(&self) -> usize {
        self.active.len()
    }
    pub fn playing_timeline_label_at(&self, i: usize) -> String {
        self.active
            .get(i)
            .map(|p| timeline_key(&self.timeline(p.idx).label))
            .unwrap_or_default()
    }
    pub fn playing_timeline_flags_at(&self, i: usize) -> u32 {
        self.active.get(i).map(|p| 1 | p.flags()).unwrap_or(0)
    }
    pub fn is_timeline_playing(&self, name: &str) -> bool {
        if name.is_empty() {
            !self.active.is_empty()
        } else {
            self.playing_index(name).is_some()
        }
    }
    pub fn is_loop_timeline(&self, name: &str) -> bool {
        self.timeline_index(name).is_some_and(|idx| {
            let t = self.timeline(idx);
            t.loops() || (t.loop_begin < 0. && self.samples[idx].is_none())
        })
    }
    pub fn get_timeline_total_frame_count(&self, name: &str) -> f32 {
        let Some(idx) = self.timeline_index(name) else {
            return 0.;
        };
        let t = self.timeline(idx);
        if t.loops() || (t.loop_begin < 0. && self.samples[idx].is_none()) {
            return 0.;
        }
        if t.last_time >= 0. {
            return t.last_time as f32;
        }
        t.variables
            .iter()
            .filter_map(|v| v.frames.last())
            .fold(0f32, |end, k| end.max(k.time as f32))
    }
    pub fn get_timeline_blend_ratio(&self, name: &str) -> f32 {
        self.timeline_index(name)
            .and_then(|i| self.samples[i])
            .unwrap_or(0.)
    }
    pub fn set_timeline_blend_ratio(
        &mut self,
        name: &str,
        ratio: f32,
        duration: f32,
        easing: f32,
        stop: bool,
    ) -> Result<()> {
        finite(ratio)?;
        finite(duration)?;
        finite(easing)?;
        trace!(
            self,
            "SetTimelineBlendRatio {name} {ratio:.6} {duration:.6} {easing:.6} {}",
            u8::from(stop)
        );
        if let Some(i) = self.playing_index(name) {
            self.active[i]
                .weight
                .set(ratio, duration, easing, self.queuing)?;
            self.active[i].fading = stop;
        }
        Ok(())
    }
    pub fn fade_in_timeline(&mut self, name: &str, duration: f32, easing: f32) -> Result<()> {
        if self.timeline_index(name).is_none() {
            trace!(self, "FadeInTimeline {name} {duration:.6} {easing:.6}");
            return Ok(());
        }
        self.transaction(|p| {
            trace!(p, "FadeInTimeline {name} {duration:.6} {easing:.6}");
            let c = Command::scalar(1., duration, easing)?;
            let idx = match p.playing_index(name) {
                Some(i) => i,
                None => {
                    let Some(i) = p.play(name, 3)? else {
                        return Ok(());
                    };
                    p.active[i].weight.immediate(0.);
                    i
                }
            };
            p.active[idx].weight.set_command(c, p.queuing)?;
            p.active[idx].fading = false;
            Ok(())
        })
    }
    pub fn fade_out_timeline(&mut self, name: &str, duration: f32, easing: f32) -> Result<()> {
        trace!(self, "FadeOutTimeline {name} {duration:.6} {easing:.6}");
        if let Some(i) = self.playing_index(name) {
            self.active[i]
                .weight
                .set(0., duration, easing, self.queuing)?;
            self.active[i].fading = true;
        }
        Ok(())
    }
    pub fn play_timeline(&mut self, name: &str, flags: u32) -> Result<()> {
        if flags & !7 != 0 {
            return Err(Error::Unsupported("PSB playback flags"));
        }
        self.transaction(|p| {
            trace!(p, "PlayTimeline {name} {flags}");
            p.play(name, flags).map(|_| ())
        })
    }
    fn stop_all(&mut self) {
        self.held |= self.active.iter().any(|p| !p.offsets.is_empty());
        self.active.clear();
    }
    pub fn stop_timeline(&mut self, name: &str) -> Result<()> {
        trace!(self, "StopTimeline {name}");
        if name.is_empty() {
            self.stop_all();
        } else if let Some(i) = self.playing_index(name) {
            self.held |= !self.active.remove(i).offsets.is_empty();
        }
        Ok(())
    }
    pub(super) fn play(&mut self, name: &str, flags: u32) -> Result<Option<usize>> {
        if flags & 1 == 0 {
            self.stop_all();
        }
        let Some(idx) = self.timeline_index(name) else {
            return Ok(None);
        };
        let mut play = Playing::new(idx, flags);
        self.cue(&mut play, 0.)?;
        self.samples[idx] = Some(1.);
        let slot = if let Some(i) = self.active.iter().position(|p| p.idx == idx) {
            self.held |= !self.active[i].offsets.is_empty();
            self.active[i] = play;
            i
        } else {
            if self.active.len() >= 1024 {
                return Err(Error::Limit("active PSB timelines"));
            }
            self.active.push(play);
            self.active.len() - 1
        };
        Ok(Some(slot))
    }
    pub(super) fn cue(&mut self, p: &mut Playing, start: f32) -> Result<()> {
        // Tracks remain in the Arc model. Only cursors and offset controllers
        // belong to the play, including when a loop wraps in the same tick.
        let model = self.model.clone();
        let def = &model.primary_archive().timelines[p.idx];
        p.frame = finite(start)?;
        p.end = finite(def.last_time as f32)?.max(0.);
        p.cursors.clear();
        let (mut records, mut names) = (0usize, 0usize);
        for track in &def.variables {
            let f = &track.frames;
            let Some(last) = f.last() else { continue };
            if last.content.is_some() {
                return Err(Error::Unsupported("PSB timeline lacks terminal lookahead"));
            }
            if f.len() == 1 {
                continue;
            }
            records += f.len();
            names += track.label.len();
            if records > 65536 || p.cursors.len() >= 1024 || names > 1 << 20 {
                return Err(Error::Limit("PSB timeline records"));
            }
            valid_name(&track.label)?;
            if def.last_time < 0. {
                p.end = p.end.max(finite(last.time as f32)?);
            }
            let instant = self.layout.instant.contains(&track.label);
            if p.flags() & 4 != 0 && instant {
                p.cursors.push(0);
                continue;
            }
            let offset = p.differential && !instant;
            if offset && !p.offsets.contains_key(&track.label) {
                p.offsets.insert(track.label.clone(), Transition::default());
            }
            let logical = f.len() - 1;
            let cursor = f[1..logical].partition_point(|v| v.time as f32 <= start);
            p.cursors.push(cursor);
            let mut selected = cursor;
            while selected > 0 && f[selected].kind == 0 {
                selected -= 1;
            }
            let key = &f[selected];
            if key.kind == 0 || key.time as f32 > start {
                continue;
            }
            let duration = (finite(f[selected + 1].time as f32)? - start - 1.).max(0.);
            let (value, easing) = data(key)?;
            if offset {
                p.offsets
                    .get_mut(&track.label)
                    .ok_or(Error::Invalid("PSB timeline offset"))?
                    .set(value, duration, easing, self.queuing)?;
            } else {
                self.write_variable(&track.label, value, duration, easing, self.queuing)?;
            }
        }
        Ok(())
    }
    pub(super) fn forward(
        &mut self,
        p: &mut Playing,
        def: &Timeline,
        frame: f32,
        inclusive: bool,
    ) -> Result<()> {
        finite(frame)?;
        let flags = p.flags();
        let mut cursors = p.cursors.iter_mut();
        for track in &def.variables {
            let f = &track.frames;
            if f.len() < 2 {
                continue;
            }
            let cursor = cursors
                .next()
                .ok_or(Error::Invalid("PSB timeline cursor count"))?;
            if *cursor + 2 >= f.len() {
                continue;
            }
            let instant =
                (p.differential || flags & 4 != 0) && self.layout.instant.contains(&track.label);
            if flags & 4 != 0 && instant {
                continue;
            }
            while *cursor + 2 < f.len() {
                let key = &f[*cursor + 1];
                let time = finite(key.time as f32)?;
                if time > frame || (!inclusive && time == frame) {
                    break;
                }
                if key.kind != 0 {
                    let duration =
                        finite(finite(f[*cursor + 2].time as f32)? - frame - 1.)?.max(0.);
                    let (value, easing) = data(key)?;
                    if p.differential && !instant {
                        let cmd = Command {
                            target: [value, 0., 0., 0.],
                            duration,
                            exponent: controller_exponent(easing)?,
                        };
                        p.offsets
                            .get_mut(&track.label)
                            .ok_or(Error::Invalid("PSB timeline offset"))?
                            .set_command(cmd, self.queuing)?;
                    } else {
                        self.write_variable(&track.label, value, duration, easing, self.queuing)?;
                    }
                }
                *cursor += 1;
            }
        }
        p.frame = frame;
        Ok(())
    }
    pub(super) fn advance_timelines(&mut self, delta: f32) -> Result<()> {
        if self.active.is_empty() {
            return Ok(());
        }
        let model = self.model.clone();
        let mut active = std::mem::take(&mut self.active);
        let mut keep = 0;
        for i in 0..active.len() {
            let p = &mut active[i];
            let def = &model.primary_archive().timelines[p.idx];
            let mut target = finite(p.frame + delta)?;
            let loops = def.loops();
            if loops {
                p.tick(delta, &mut self.samples)?;
                let mut wraps = 0;
                while target as f64 >= def.loop_end {
                    wraps += 1;
                    if wraps > 1024 {
                        return Err(Error::Limit("PSB timeline wraps"));
                    }
                    self.forward(p, def, def.loop_end as f32, false)?;
                    target = finite((def.loop_begin + target as f64 - def.loop_end) as f32)?;
                    self.cue(p, def.loop_begin as f32)?;
                    p.loop_cued = true;
                }
            }
            self.forward(p, def, target, true)?;
            if !loops {
                p.tick(delta, &mut self.samples)?;
            }
            if (!loops && target >= p.end) || (delta > 0. && p.fading && !p.weight.animating()) {
                continue;
            }
            if i != keep {
                active.swap(i, keep);
            }
            keep += 1;
        }
        active.truncate(keep);
        self.active = active;
        Ok(())
    }
    fn pass_remaining(&mut self, p: &Playing) -> Result<()> {
        let model = self.model.clone();
        let def = &model.primary_archive().timelines[p.idx];
        for (track, &cursor) in def
            .variables
            .iter()
            .filter(|t| t.frames.len() >= 2)
            .zip(&p.cursors)
        {
            if p.differential && !self.layout.instant.contains(&track.label) {
                continue;
            }
            for key in &track.frames[cursor + 1..] {
                if key.kind != 0 && key.content.is_some() {
                    let (v, e) = data(key)?;
                    if self.write_variable(&track.label, v, key.time as f32, e, self.queuing)? {
                        self.displayed.remove(&track.label);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn pass(&mut self) -> Result<()> {
        self.transaction(|s| {
            trace!(s, "Pass ");
            for mut p in std::mem::take(&mut s.active) {
                if !s.timeline(p.idx).loops() {
                    if p.differential {
                        if p.flags() & 4 == 0 {
                            p.weight.set(0., 20., 0., s.queuing)?;
                            p.fading = true;
                            s.pass_remaining(&p)?;
                            p.passed = true;
                        }
                    } else {
                        s.pass_remaining(&p)?;
                        if !p.skip_instant {
                            continue;
                        }
                    }
                }
                s.active.push(p);
            }
            Ok(())
        })
    }
    pub fn skip(&mut self) -> Result<()> {
        self.transaction(|s| s.finish(false))
    }
    pub fn step(&mut self) -> Result<()> {
        self.transaction(|s| s.finish(true))
    }
    fn finish(&mut self, step: bool) -> Result<()> {
        trace!(self, "{} ", if step { "Step" } else { "Skip" });
        let offsets =
            !self.differences.is_empty() || self.active.iter().any(|p| !p.offsets.is_empty());
        let mut previous = offsets.then(|| self.current_pose(false)).transpose()?;
        let model = self.model.clone();
        for mut p in std::mem::take(&mut self.active) {
            let def = &model.primary_archive().timelines[p.idx];
            if !def.loops() || (step && p.fading) {
                let end = p.end;
                self.forward(&mut p, def, end, true)?;
                continue;
            }
            if step && !p.loop_cued {
                let distance = def.loop_end as f32 - p.frame;
                self.forward(&mut p, def, def.loop_end as f32, false)?;
                self.cue(&mut p, def.loop_begin as f32)?;
                p.loop_cued = true;
                self.forward(&mut p, def, def.loop_begin as f32, true)?;
                if p.differential {
                    p.weight.process(distance)?;
                    for c in p.offsets.values_mut() {
                        c.process(distance)?;
                    }
                }
            }
            p.weight.skip();
            self.active.push(p);
        }
        self.rot.skip();
        self.outer_rot.skip();
        for c in self.differences.values_mut() {
            c.skip();
        }
        self.coord.skip();
        self.scale.skip();
        self.color.skip();
        self.mouths.skip();
        self.selectors.skip(&mut self.variables)?;
        for (name, g) in &mut self.graphs {
            if !g.running() {
                continue;
            }
            let c = self
                .variables
                .get_mut(name)
                .ok_or(Error::Invalid("PSB expression receiver"))?;
            c.immediate(g.skip(c.get()));
        }
        for c in self.variables.values_mut() {
            c.skip();
        }
        self.physics.reset();
        for name in self.physics.output.keys() {
            if self.displayed.contains_key(name) {
                continue;
            }
            if previous.is_none() {
                previous = Some(self.current_pose(false)?);
            }
            let v = previous
                .as_ref()
                .and_then(|p| p.variables.get(name))
                .copied()
                .unwrap_or(0.);
            self.displayed.insert(name.clone(), v);
        }
        self.publish_physics()?;
        if offsets {
            let after = self.current_pose(false)?;
            if let Some(prior) = previous {
                for (name, value) in prior.variables {
                    if after.variables.get(&name) != Some(&value) {
                        self.displayed.entry(name).or_insert(value);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn is_animating(&self) -> bool {
        if self.rot.animating()
            || self.outer_rot.animating()
            || self.coord.animating()
            || self.scale.animating()
            || self
                .active
                .iter()
                .any(|p| !self.timeline(p.idx).loops() || p.weight.animating())
        {
            return true;
        }
        let owns = |name: &str| {
            self.active.iter().any(|p| {
                self.timeline(p.idx)
                    .variables
                    .iter()
                    .any(|track| !track.frames.is_empty() && track.label == name)
            })
        };
        if self.mouths.animating(owns) {
            return true;
        }
        self.variables.iter().any(|(name, c)| {
            (c.animating()
                || self.graphs.get(name).is_some_and(Graph::running)
                || self.selectors.animating(name))
                && !owns(name)
        })
    }
}
impl Playing {
    pub(super) fn sync(&mut self, src: &Self) {
        self.idx = src.idx;
        self.differential = src.differential;
        self.fading = src.fading;
        self.passed = src.passed;
        self.loop_cued = src.loop_cued;
        self.skip_instant = src.skip_instant;
        self.weight.sync(&src.weight);
        crate::transition::sync_map(&mut self.offsets, &src.offsets, Transition::sync);
        self.frame = src.frame;
        self.end = src.end;
        self.cursors.clone_from(&src.cursors);
    }
}
