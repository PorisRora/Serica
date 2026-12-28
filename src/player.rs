// SPDX-License-Identifier: GPL-3.0-or-later
//! Motion and plotting are separate. Inspecting or drawing a frame never
//! advances the clock. Each actor owns scratch buffers and its display state.
use crate::{
    motion::{ArchiveRole, AtlasStorage, ParseOptions},
    plan::{cached_points, Compiler, Frame},
    Error, Model, Player, Result,
};
use std::sync::Arc;

/// Files are supplied in registration order. A group's primary archive is last.
pub fn read_group(files: &[&[u8]], storage: AtlasStorage) -> Result<Arc<Model>> {
    read_group_with_options(files, storage, |_| ParseOptions::default())
}

/// The host may supply the same import options as the standalone motion API.
/// The caller selects the profile explicitly; failed parsing never retries
/// alternate profiles or relaxes a format limit.
pub fn read_group_with_options(
    files: &[&[u8]],
    storage: AtlasStorage,
    options: impl Fn(&[u8]) -> ParseOptions,
) -> Result<Arc<Model>> {
    if files.is_empty() {
        return Err(Error::Invalid("no model data"));
    }
    if files.len() > 1024 {
        return Err(Error::Limit("archive count"));
    }
    let mut bytes: usize = 512 << 20;
    let mut decoded: usize = 512 << 20;
    let mut models = Vec::with_capacity(files.len());
    for (i, file) in files.iter().enumerate() {
        bytes = bytes
            .checked_sub(file.len())
            .ok_or(Error::Limit("archive bytes"))?;
        let role = if files.len() == 1 {
            ArchiveRole::Standalone
        } else if i + 1 == files.len() {
            ArchiveRole::Primary
        } else {
            ArchiveRole::Library
        };
        let model = Model::read(file, &options(file), storage, role)?;
        decoded = decoded
            .checked_sub(model.archive_structure_bytes)
            .ok_or(Error::Limit("archive structures"))?;
        for src in model.sources.values() {
            decoded = decoded
                .checked_sub(src.texture.rgba_bytes()?)
                .ok_or(Error::Limit("archive surface bytes"))?;
        }
        models.push(Arc::new(model));
    }
    if models.len() == 1 {
        Ok(models.pop().unwrap())
    } else {
        Ok(Arc::new(Model::compose(models)?))
    }
}
pub struct Actor {
    player: Player,
    compiler: Compiler,
    prepared: Option<crate::scene::Scene>,
    was_drawn: bool,
}
impl Actor {
    pub fn new(model: Arc<Model>) -> Result<Self> {
        Ok(Self::from_player(Player::new(model)?))
    }
    pub fn from_player(mut player: Player) -> Self {
        player.ensure_embedded_point_sampler(cached_points);
        let compiler = Compiler::new(player.model_arc());
        Self {
            player,
            compiler,
            prepared: None,
            was_drawn: false,
        }
    }
    pub fn player(&self) -> &Player {
        &self.player
    }
    /// An entire player can be replaced through this borrow. Advance the new
    /// player through the actor or reacquire the borrow for standalone progress.
    pub fn player_mut(&mut self) -> &mut Player {
        self.prepared = None;
        self.player.ensure_embedded_point_sampler(cached_points);
        &mut self.player
    }
    /// Dispatch still goes through the public validator. Only proven
    /// queries leave a freshly sampled scene untouched.
    pub(crate) fn invoke(&mut self, method: &str, args: &[crate::Value]) -> Result<crate::Value> {
        let player =
            if method.starts_with("get") || method.starts_with("is") || method.starts_with("count")
            {
                &mut self.player
            } else {
                self.player_mut()
            };
        player.call(method, args)
    }
    pub fn script_clone(&self) -> Result<Self> {
        Ok(Self::from_player(self.player.script_clone()?))
    }
    pub fn progress(&mut self, frames: f32) -> Result<()> {
        self.sync_compiler();
        let draw = std::mem::take(&mut self.was_drawn) && !self.player.is_hidden();
        self.prepared = None;
        // A fresh player can share the old model, so model identity alone
        // cannot establish that the physics sampler is installed.
        self.player.ensure_embedded_point_sampler(cached_points);
        let compiler = &mut self.compiler;
        let mut candidate = None;
        self.player.progress_with_anchors(
            frames,
            Some(&mut |model, pose, cache, points| {
                compiler.points_into(model, pose, cache, draw.then_some(&mut candidate), points)
            }),
        )?;
        // No partially evaluated scene may survive a failed tick.
        self.prepared = candidate;
        Ok(())
    }
    fn sync_compiler(&mut self) {
        // player_mut can replace the model. Every record is model-local.
        if !std::ptr::eq(self.player.model(), &**self.compiler.model()) {
            self.prepared = None;
            self.compiler = Compiler::new(self.player.model_arc());
        }
    }
    pub fn retained_grid_bytes(&self) -> usize {
        self.compiler.retained_grid_bytes()
    }
    pub fn frame(&mut self, width: u32, height: u32) -> Result<Option<Frame<'_>>> {
        if self.player.is_hidden() {
            return Ok(None);
        }
        self.sync_compiler();
        let pose = self.player.display_view()?;
        let staged = self
            .prepared
            .take()
            .filter(|_| self.player.matches_sampled_pose(&pose));
        self.was_drawn = true;
        Ok(Some(self.compiler.compile(
            &pose,
            width,
            height,
            Some(self.player.frame_cache()),
            staged,
        )?))
    }
}
