// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn channels(map: &Channels) -> V {
    V::Object(map.iter().map(|(k, c)| (k.clone(), c.state())).collect())
}
fn scalar_table(map: &Scalars) -> V {
    V::Object(map.iter().map(|(k, &v)| (k.clone(), V::num(v))).collect())
}
fn load_channels(v: &V) -> Result<Channels> {
    let obj = v.as_object()?;
    if obj.len() > 4096 {
        return Err(Error::Limit("saved PSB channels"));
    }
    obj.iter()
        .map(|(k, v)| Ok((valid_name(k)?.to_owned(), Transition::from_state(v, 1)?)))
        .collect()
}
fn load_values(v: &V, max: usize) -> Result<Scalars> {
    let obj = v.as_object()?;
    if obj.len() > max {
        return Err(Error::Limit("saved PSB samples"));
    }
    obj.iter()
        .map(|(k, v)| Ok((valid_name(k)?.to_owned(), v.finite()?)))
        .collect()
}

impl Player {
    pub fn script_clone(&self) -> Result<Self> {
        let mut p = self.clone();
        if !p.physics.empty() {
            p.physics.reset();
            p.physics.assign(&self.physics)?;
        }
        p.cache.evaluate(&p.model, &p.view, None, true)?;
        Ok(p)
    }
    pub fn assign_state(&mut self, src: &Self) -> Result<()> {
        self.transaction(|p| {
            let prior_dirty = p.dirty;
            p.coord = src.coord.clone();
            p.scale = src.scale.clone();
            p.color = src.color.clone();
            p.grayscale = src.grayscale.clone();
            p.rot = src.rot.clone();
            p.outer_rot = src.outer_rot.clone();
            p.mesh = src.mesh;
            p.scales = src.scales;
            p.queuing = src.queuing;
            p.original = src.original;
            p.hidden = src.hidden;
            p.smoothing = src.smoothing;
            p.stereo.settings = src.stereo.settings;
            p.physics.assign(&src.physics)?;
            p.orbits = src.orbits.clone();
            p.selectors.assign(&src.selectors);
            p.mouths.assign(&src.mouths);
            for (name, g) in &mut p.graphs {
                if let Some(from) = src.graphs.get(name) {
                    if p.layout.routes.get(name) == src.layout.routes.get(name) {
                        g.assign(from);
                    }
                }
            }
            if Arc::ptr_eq(&p.model, &src.model) {
                p.eyes.share_random(&src.eyes);
            }
            p.buffer = src.buffer.clone();
            for (name, c) in &src.variables {
                if src.route(name) == p.route(name) {
                    p.variables.insert(name.clone(), c.clone());
                }
            }
            if p.variables.len() > 4096 {
                return Err(Error::Limit("assigned PSB channels"));
            }
            p.active.clear();
            let model = p.model.clone();
            for play in &src.active {
                let label = &src.timeline(play.idx).label;
                if let Some(slot) = p.play(label, play.flags() | 1)? {
                    let mut dest = p.active.remove(slot);
                    let def = &model.primary_archive().timelines[dest.idx];
                    p.forward(&mut dest, def, play.frame, true)?;
                    dest.weight = play.weight.clone();
                    dest.fading = play.fading;
                    p.active.insert(slot, dest);
                }
            }
            p.displayed.clear();
            p.dirty = prior_dirty;
            p.held = true;
            Ok(())
        })
    }
    /// For a short-lived rollback only. Game saves never include API log data.
    pub fn capture_checkpoint(&self) -> Result<Vec<u8>> {
        encode_state(&V::Array(vec![self.capture_state(), self.log.checkpoint()]))
    }
    pub fn restore_checkpoint(&mut self, bytes: &[u8]) -> Result<()> {
        let value = decode_state(bytes)?;
        let [pose, records] = value.as_array()? else {
            return Err(Error::Invalid("actor checkpoint"));
        };
        let log = ApiLog::from_checkpoint(records)?;
        self.restore_state(pose)?;
        self.log = log;
        Ok(())
    }
    pub fn capture(&self) -> Result<Vec<u8>> {
        encode_state(&self.capture_state())
    }
    pub fn capture_state(&self) -> V {
        let mut o = Object::new();
        o.insert("version".into(), V::num(1));
        o.insert("variables".into(), channels(&self.variables));
        if !self.user_transitions.is_empty() {
            o.insert(
                "user_transitions".into(),
                V::Array(
                    self.user_transitions
                        .iter()
                        .cloned()
                        .map(V::String)
                        .collect(),
                ),
            );
        }
        o.insert("variable_buffer".into(), scalar_table(&self.buffer));
        if !self.graphs.is_empty() {
            o.insert(
                "graphs".into(),
                V::Object(
                    self.graphs
                        .iter()
                        .map(|(k, g)| (k.clone(), g.state()))
                        .collect(),
                ),
            );
        }
        if !self.selectors.empty() {
            o.insert("selectors".into(), self.selectors.state());
        }
        if !self.mouths.empty() {
            o.insert("mouths".into(), self.mouths.state());
        }
        if !self.orbits.empty()
            || self
                .model
                .primary_archive()
                .metadata
                .get("orbitControl")
                .is_some()
        {
            o.insert("orbits".into(), self.orbits.state());
        }
        o.insert(
            "differences".into(),
            V::Array(
                self.differences
                    .iter()
                    .map(|((m, k), c)| {
                        V::dict([
                            ("module", V::String(m.clone())),
                            ("name", V::String(k.clone())),
                            ("channel", c.state()),
                        ])
                    })
                    .collect(),
            ),
        );
        for (name, c) in [
            ("coord", &self.coord),
            ("scale", &self.scale),
            ("color", &self.color),
            ("grayscale", &self.grayscale),
        ] {
            o.insert(name.into(), c.state());
        }
        o.insert("rot".into(), self.rot.state());
        o.insert("outer_rot".into(), self.outer_rot.state());
        o.insert("physics".into(), self.physics.state());
        o.insert("eyes".into(), self.eyes.state());
        let mut display = Object::new();
        let mut offsets = Object::new();
        for (name, &v) in &self.displayed {
            let map = if self.displayed.len() > 4096 && !self.buffer.contains_key(name) {
                &mut offsets
            } else {
                &mut display
            };
            map.insert(name.clone(), V::num(v));
        }
        o.insert("displayed_physics".into(), V::Object(display));
        if !offsets.is_empty() {
            o.insert("displayed_offsets".into(), V::Object(offsets));
        }
        for (key, v) in [
            ("mesh", self.mesh),
            ("bust", self.scales[0]),
            ("hair", self.scales[1]),
            ("parts", self.scales[2]),
        ] {
            o.insert(key.into(), V::num(v));
        }
        for (key, v) in [
            ("hidden", self.hidden),
            ("smoothing", self.smoothing),
            ("queuing", self.queuing),
            ("original", self.original),
        ] {
            o.insert(key.into(), V::boolean(v));
        }
        if self.dirty {
            o.insert("controls_dirty".into(), V::num(1));
        }
        let view = &self.view;
        if self.dirty
            || self.original
            || view.x != self.coord.current[0]
            || view.y != self.coord.current[1]
            || view.scale != self.scale.get()
            || view.rot != self.rot.get()
            || view.color != self.color.current
            || view.grayscale != self.sampled_grayscale()
        {
            let [r, g, b, a] = view.color;
            o.insert(
                "displayed_transform".into(),
                V::nums([
                    view.x,
                    view.y,
                    view.scale,
                    view.rot,
                    view.grayscale,
                    r,
                    g,
                    b,
                    a,
                ]),
            );
        }
        if self.held || self.stereo.projection_pending(self.second.is_some()) {
            let mut held = Object::new();
            held.insert("variables".into(), scalar_table(&view.variables));
            held.insert("mesh".into(), V::num(view.mesh_ratio));
            held.insert("hidden".into(), V::boolean(self.buffered_hidden));
            if let Some(second) = &self.second {
                let changes = second
                    .variables
                    .iter()
                    .filter(|&(k, v)| view.variables.get(k) != Some(v))
                    .map(|(k, &v)| (k.clone(), V::num(v)))
                    .collect();
                held.insert("second_eye".into(), V::Object(changes));
            }
            o.insert("held_frame".into(), V::Object(held));
        }
        let s = self.stereo.settings;
        o.insert(
            "stereovision".into(),
            V::Array(vec![
                V::boolean(s.enabled),
                V::num(s.volume),
                V::num(s.parallax),
                V::num(s.screen),
            ]),
        );
        let plays = self
            .active
            .iter()
            .map(|p| {
                let mut r = Object::new();
                r.insert(
                    "label".into(),
                    V::String(self.timeline(p.idx).label.clone()),
                );
                r.insert("differential".into(), V::boolean(p.differential));
                r.insert("fading".into(), V::boolean(p.fading));
                r.insert("passed".into(), V::boolean(p.passed));
                r.insert("loop_cued".into(), V::boolean(p.loop_cued));
                if p.skip_instant {
                    r.insert("skip_instant".into(), V::num(1));
                }
                r.insert("weight".into(), p.weight.state());
                r.insert("offsets".into(), channels(&p.offsets));
                r.insert("frame".into(), V::num(p.frame));
                r.insert(
                    "cursors".into(),
                    V::Array(p.cursors.iter().map(|&i| V::num(i as u32)).collect()),
                );
                V::Object(r)
            })
            .collect();
        o.insert("active".into(), V::Array(plays));
        let mut samples = Object::new();
        for (idx, v) in self.samples.iter().enumerate() {
            if let Some(w) = v {
                samples.insert(self.timeline(idx).label.clone(), V::num(*w));
            }
        }
        if !samples.is_empty() {
            o.insert("timeline_samples".into(), V::Object(samples));
        }
        V::Object(o)
    }
    pub fn restore(&mut self, bytes: &[u8]) -> Result<()> {
        self.restore_state(&decode_state(bytes)?)
    }
    pub fn restore_state(&mut self, v: &V) -> Result<()> {
        if v.field("version").uint(1)? != 1 {
            return Err(Error::Unsupported("PSB player state version"));
        }
        // Initialize independently. Neither a malformed save nor a failed
        // final layer evaluation can advance the running player's clocks.
        let mut next = Self::with_seed(self.model.clone(), 0)?;
        next.restore_playback(v)?;
        next.sampler = self.sampler;
        next.log = self.log.clone();
        *self = next;
        Ok(())
    }
    fn saved_timeline(&self, label: &str) -> Result<usize> {
        self.timeline_index(label)
            .filter(|&i| self.timeline(i).label == label)
            .ok_or(Error::Invalid("saved timeline missing from model"))
    }
    fn restore_active(&mut self, v: &V) -> Result<()> {
        let a = v.field("active").as_array()?;
        if a.len() > 1024 {
            return Err(Error::Limit("saved PSB timelines"));
        }
        let model = self.model.clone();
        let mut seen = BTreeSet::new();
        for row in a {
            let idx = self.saved_timeline(row.field("label").as_str()?)?;
            if !seen.insert(idx) {
                return Err(Error::Invalid("duplicate saved timeline"));
            }
            let def = &model.primary_archive().timelines[idx];
            let mut p = Playing::new(idx, 0);
            p.differential = row.field("differential").bit()?;
            p.fading = row.field("fading").bit()?;
            p.passed = row.field("passed").bit()?;
            p.loop_cued = row.field("loop_cued").bit()?;
            p.skip_instant = row
                .get("skip_instant")
                .map(V::bit)
                .transpose()?
                .unwrap_or(false);
            let frame = row.field("frame").finite()?;
            if frame < 0.
                || (p.loop_cued && !def.loops())
                || (p.passed && (def.loops() || !p.differential))
            {
                return Err(Error::Invalid("saved PSB timeline flags"));
            }
            self.cue(&mut p, frame)?;
            let saved = row.field("cursors").as_array()?;
            if saved.len() != p.cursors.len() {
                return Err(Error::Invalid("saved PSB track count"));
            }
            for ((track, slot), item) in def
                .variables
                .iter()
                .filter(|t| t.frames.len() >= 2)
                .zip(&mut p.cursors)
                .zip(saved)
            {
                let cursor = item.uint((track.frames.len() - 2) as u32)? as usize;
                if p.passed && self.layout.instant.contains(&track.label) {
                    *slot = cursor;
                } else if cursor != *slot {
                    return Err(Error::Invalid("saved PSB timeline cursor"));
                }
            }
            p.weight = Transition::from_state(row.field("weight"), 1)?;
            let offsets = load_channels(row.field("offsets"))?;
            if offsets.keys().ne(p.offsets.keys()) {
                return Err(Error::Invalid("saved PSB offset layout"));
            }
            p.offsets = offsets;
            self.samples[idx] = Some(p.weight.get());
            self.active.push(p);
        }
        if let Some(samples) = v.get("timeline_samples") {
            for (name, val) in samples.as_object()? {
                let idx = self.saved_timeline(name)?;
                self.samples[idx] = Some(val.finite()?);
            }
        }
        Ok(())
    }
    fn restore_playback(&mut self, v: &V) -> Result<()> {
        self.restore_active(v)?;
        let channels = load_channels(v.field("variables"))?;
        if let Some(users) = v.get("user_transitions") {
            for item in users.as_array()? {
                let name = item.as_str()?;
                if !channels.contains_key(name)
                    || self.layout.routes.contains_key(name)
                    || self.layout.instant.contains(name)
                    || !self.user_transitions.insert(name.to_owned())
                {
                    return Err(Error::Invalid("saved PSB user transition"));
                }
            }
        }
        if self.variables.keys().any(|k| !channels.contains_key(k)) {
            return Err(Error::Invalid("missing saved model variable"));
        }
        self.variables = channels;
        if let Some(graphs) = v.get("graphs") {
            if self.graphs.len() != graphs.as_object()?.len() {
                return Err(Error::Invalid("saved PSB graphs"));
            }
            for (name, g) in &mut self.graphs {
                g.restore(graphs.required(name)?)?;
            }
        }
        if let Some(sel) = v.get("selectors") {
            self.selectors.restore(sel)?;
        }
        if !self.mouths.empty() || v.get("mouths").is_some() {
            self.mouths.restore(v.field("mouths"))?;
        }
        if let Some(o) = v.get("orbits") {
            self.orbits.restore(o)?;
        }
        let diffs = v.field("differences").as_array()?;
        if diffs.len() > 4096 {
            return Err(Error::Limit("saved PSB differences"));
        }
        for row in diffs {
            let key = (
                valid_name(row.field("module").as_str()?)?.to_owned(),
                valid_name(row.field("name").as_str()?)?.to_owned(),
            );
            if self
                .differences
                .insert(key, Transition::from_state(row.field("channel"), 1)?)
                .is_some()
            {
                return Err(Error::Invalid("duplicate saved difference"));
            }
        }
        self.coord = Transition::from_state(v.field("coord"), 2)?;
        self.scale = Transition::from_state(v.field("scale"), 1)?;
        self.color = Transition::from_state(v.field("color"), 4)?;
        self.grayscale = Transition::from_state(v.field("grayscale"), 1)?;
        self.rot.restore(v.field("rot"))?;
        self.outer_rot.restore(v.field("outer_rot"))?;
        self.physics.restore(v.field("physics"))?;
        self.eyes.restore(v.field("eyes"))?;
        self.buffer = load_values(v.field("variable_buffer"), 4096)?;
        self.displayed = load_values(v.field("displayed_physics"), 4096)?;
        if let Some(offsets) = v.get("displayed_offsets") {
            let declared = self.current_pose(false)?;
            for (key, val) in load_values(offsets, declared.variables.len())? {
                if self.buffer.contains_key(&key)
                    || !declared.variables.contains_key(&key)
                    || self.displayed.insert(key, val).is_some()
                {
                    return Err(Error::Invalid("saved display offset"));
                }
            }
        }
        self.set_mesh_division_ratio(v.field("mesh").finite()?)?;
        self.scales = [
            v.field("bust").finite()?,
            v.field("hair").finite()?,
            v.field("parts").finite()?,
        ];
        self.hidden = v.field("hidden").bit()?;
        self.smoothing = v.field("smoothing").bit()?;
        self.queuing = v.field("queuing").bit()?;
        self.original = v.field("original").bit()?;
        self.dirty = v
            .get("controls_dirty")
            .map(V::bit)
            .transpose()?
            .unwrap_or(false);
        if let Some(t) = v.get("displayed_transform") {
            let [x, y, scale, rot, gray, r, g, b, a] = t.floats::<9>()?;
            if !(0.0..=1.0).contains(&gray) {
                return Err(Error::Invalid("saved PSB grayscale"));
            }
            self.view.x = x;
            self.view.y = y;
            self.view.scale = scale;
            self.view.rot = rot;
            self.view.grayscale = gray;
            self.view.color = [r, g, b, a];
        } else {
            let mut view = std::mem::take(&mut self.view);
            self.sample_transform(&mut view)?;
            self.view = view;
        }
        if let Some(stereo) = v.get("stereovision") {
            let [enabled, volume, parallax, screen] = stereo.as_array()? else {
                return Err(Error::Invalid("saved stereovision"));
            };
            self.stereo.settings = StereoSettings {
                enabled: enabled.bit()?,
                volume: volume.finite()?,
                parallax: parallax.finite()?,
                screen: screen.uint(u32::MAX)?,
            };
        }
        if let Some(frame) = v.get("held_frame") {
            let mesh = frame.field("mesh").finite()?;
            if mesh < 0. {
                return Err(Error::Invalid("held PSB mesh ratio"));
            }
            self.view.mesh_ratio = mesh;
            self.view.variables = load_values(frame.field("variables"), 65536)?;
            if let Some(changes) = frame.get("second_eye") {
                let mut next = self.view.clone();
                for (k, v) in changes.as_object()? {
                    *next
                        .variables
                        .get_mut(k)
                        .ok_or(Error::Invalid("held stereo variable"))? = v.finite()?;
                }
                self.second = Some(next);
            }
            self.buffered_hidden = frame.field("hidden").bit()?;
            self.cache.evaluate(&self.model, &self.view, None, true)?;
            self.held = true;
        } else {
            self.publish(self.try_display_pose()?, None)?;
        }
        Ok(())
    }
}
