// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::transition::{sync_map, sync_scalars};

/// Scratch space is never part of a logical snapshot. A clone obtains a
/// fresh staging buffer only when it actually advances.
#[derive(Debug, Default)]
pub(super) struct Scratch(Option<Box<Player>>);
impl Clone for Scratch {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl Player {
    /// The previous output is immutable during evaluation. Only after the
    /// point sampler and all controllers succeed may this frame be observed.
    pub fn progress(&mut self, frames: f32) -> Result<()> {
        self.progress_with(frames, None)
    }
    /// The optional evaluator is used only for an embedded point sampler.
    /// It sees the exact pose used to update the supplied selection cache.
    pub fn progress_with(
        &mut self,
        frames: f32,
        evaluator: Option<&mut PointEvaluator<'_>>,
    ) -> Result<()> {
        match evaluator {
            Some(f) => self.progress_with_anchors(
                frames,
                Some(&mut |model, pose, samples, out| {
                    for (key, p) in f(model, pose, samples)? {
                        out.first(&key, p);
                    }
                    Ok(())
                }),
            ),
            None => self.progress_with_anchors(frames, None),
        }
    }
    /// Same transaction as progress_with, with storage scoped to the
    /// candidate physics controller instead of an allocated point map.
    pub fn progress_with_anchors(
        &mut self,
        frames: f32,
        evaluator: Option<&mut AnchorEvaluator<'_>>,
    ) -> Result<()> {
        let mut next = match self.scratch.0.take() {
            Some(mut slot)
                if Arc::ptr_eq(&slot.layout, &self.layout)
                    && Arc::ptr_eq(&slot.model, &self.model) =>
            {
                slot.sync_for_progress(self);
                slot
            }
            _ => Box::new(self.clone()),
        };
        next.advance(frames, self, evaluator)?;
        std::mem::swap(self, &mut *next);
        self.scratch.0 = Some(next);
        Ok(())
    }
    fn sync_for_progress(&mut self, source: &Self) {
        self.sampler = source.sampler;
        self.log = source.log.clone();
        if self.user_transitions != source.user_transitions {
            self.user_transitions.clone_from(&source.user_transitions);
        }
        sync_map(&mut self.variables, &source.variables, Transition::sync);
        sync_scalars(&mut self.buffer, &source.buffer);
        // Graph and controller topology is fixed by the immutable layout.
        for (a, b) in self.graphs.values_mut().zip(source.graphs.values()) {
            a.assign(b);
        }
        self.selectors.sync(&source.selectors);
        self.mouths.sync(&source.mouths);
        self.orbits.sync(&source.orbits);
        self.eyes.sync(&source.eyes);
        self.physics.sync(&source.physics);
        self.stereo.settings = source.stereo.settings;
        self.active.truncate(source.active.len());
        for (dst, src) in self.active.iter_mut().zip(&source.active) {
            dst.sync(src);
        }
        self.active
            .extend_from_slice(&source.active[self.active.len()..]);
        self.samples.clone_from(&source.samples);
        sync_map(&mut self.differences, &source.differences, Transition::sync);
        self.coord.sync(&source.coord);
        self.scale.sync(&source.scale);
        self.color.sync(&source.color);
        self.grayscale.sync(&source.grayscale);
        self.rot.sync(&source.rot);
        self.outer_rot.sync(&source.outer_rot);
        self.mesh = source.mesh;
        self.scales = source.scales;
        self.hidden = source.hidden;
        self.smoothing = source.smoothing;
        self.queuing = source.queuing;
        self.original = source.original;
        self.dirty = source.dirty;
        self.buffered_hidden = source.buffered_hidden;
        self.visibility_changed = source.visibility_changed;
        self.held = source.held;
        // Ordinary progress completely reconstructs both eyes and render-only
        // overrides. Log playback can execute Skip/Step before that happens.
        if self.log.replaying() {
            self.view.sync(&source.view);
            if let Some(other) = &source.second {
                self.second.get_or_insert_with(Pose::default).sync(other);
            } else {
                self.second = None;
            }
            sync_scalars(&mut self.displayed, &source.displayed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sync_copies_shared_channels_once_even_if_a_suffix_changes() {
        let mut before = std::collections::BTreeMap::from([("a", 10), ("b", 20), ("d", 40)]);
        let mut after = std::collections::BTreeMap::from([("a", 11), ("c", 31), ("d", 41)]);
        let mut copies = 0;
        sync_map(&mut before, &after, |dst, src| {
            copies += 1;
            *dst = *src;
        });
        assert_eq!(copies, 2);
        assert_eq!(before, after);
        after.insert("z", 90);
        sync_map(&mut before, &after, |dst, src| *dst = *src);
        assert_eq!(before, after);
        after.remove("z");
        sync_map(&mut before, &after, |dst, src| *dst = *src);
        assert_eq!(before, after);
    }

    #[test]
    fn refresh_keeps_controller_outputs_between_variable_keys() -> Result<()> {
        let mut p = Player::with_seed(Arc::new(Model::default()), 1)?;
        p.variables.insert("a".into(), Transition::scalar(4.));
        p.variables.insert("z".into(), Transition::scalar(-2.));
        p.buffer.insert("a".into(), 0.);
        p.buffer.insert("output".into(), 7.);
        p.refresh()?;
        assert_eq!(p.buffer["a"], 4.);
        assert_eq!(p.buffer["output"], 7.);
        assert_eq!(p.buffer["z"], -2.);
        Ok(())
    }

    #[test]
    fn alternating_allocations_and_clones_are_isolated() -> Result<()> {
        let mut p = Player::with_seed(Arc::new(Model::default()), 1)?;
        p.add_user_defined_variable("alpha")?;
        p.set_variable("alpha", 8., 8., 0.)?;
        p.progress(1.)?;
        p.progress(1.)?;
        let map = std::ptr::from_ref(&p.variables["alpha"]);
        let view = std::ptr::from_ref(&p.view.variables["alpha"]);
        let mut fork = p.clone();
        assert!(fork.scratch.0.is_none());
        p.progress(1.)?;
        p.progress(1.)?;
        assert_eq!(map, std::ptr::from_ref(&p.variables["alpha"]));
        assert_eq!(view, std::ptr::from_ref(&p.view.variables["alpha"]));
        assert_eq!(p.get_variable("alpha"), 4.);
        assert_eq!(fork.get_variable("alpha"), 2.);
        fork.set_variable("alpha", 0., 0., 0.)?;
        fork.progress(1.)?;
        assert_eq!(fork.get_variable("alpha"), 0.);
        assert_eq!(p.get_variable("alpha"), 4.);
        Ok(())
    }
    #[test]
    fn changed_channels_and_replay_survive_warm_buffers() -> Result<()> {
        let mut p = Player::new(Arc::new(Model::default()))?;
        p.progress(1.)?;
        p.progress(1.)?;
        p.set_variable("fresh", 9., 0., 0.)?;
        p.set_variable_diff("effect", "fresh", 2., 0., 0.)?;
        p.call(
            "setAPILog",
            &[V::String(
                "SetCoord 4 8 0 0\nStep\nCalcLayerFrameInfo 0".into(),
            )],
        )?;
        p.call("startReplayAPILog", &[])?;
        p.progress(1.)?;
        assert_eq!(p.pose().variables["fresh"], 11.);
        assert_eq!(p.get_coord(), [4., 8.]);
        let wire = p.capture()?;
        assert!(p.progress(f32::INFINITY).is_err());
        assert_eq!(p.capture()?, wire);
        p.progress(1.)?;
        assert_eq!(p.pose().variables["fresh"], 11.);
        Ok(())
    }
}
