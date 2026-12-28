// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

/// Script input arity. Reference ownership, player-to-player transfers and
/// rendering are handled by the embedding layer, which owns those objects.
pub const PLAYER_METHODS: &[(&str, usize)] = &[
    ("addUserDefinedVariable", 1),
    ("clearAPILog", 0),
    ("countCharaProfiles", 0),
    ("countDiffTimelines", 0),
    ("countMainTimelines", 0),
    ("countPlayingTimelines", 0),
    ("countVariableFrameAt", 1),
    ("countVariables", 0),
    ("fadeInTimeline", 3),
    ("fadeOutTimeline", 3),
    ("getAPILog", 0),
    ("getBlinkEnabled", 0),
    ("getBustScale", 0),
    ("getCharaHeight", 0),
    ("getCharaProfile", 1),
    ("getCharaProfileLabelAt", 1),
    ("getColor", 0),
    ("getCoord", 0),
    ("getDiffTimelineLabelAt", 1),
    ("getGrayscale", 0),
    ("getHairScale", 0),
    ("getMainTimelineLabelAt", 1),
    ("getMeshDivisionRatio", 0),
    ("getOuterForce", 1),
    ("getOuterRot", 0),
    ("getPartsScale", 0),
    ("getPlayingTimelineFlagsAt", 1),
    ("getPlayingTimelineLabelAt", 1),
    ("getQueuing", 0),
    ("getRot", 0),
    ("getScale", 0),
    ("getSmoothing", 0),
    ("getState", 1),
    ("getStereovisionEnabled", 0),
    ("getStereovisionParallaxRatio", 0),
    ("getStereovisionRenderScreen", 0),
    ("getStereovisionVolume", 0),
    ("getSuitableClearColor", 0),
    ("getTimelineBlendRatio", 1),
    ("getTimelineTotalFrameCount", 1),
    ("getVariable", 1),
    ("getVariableDiff", 2),
    ("getVariableFrameLabelAt", 2),
    ("getVariableFrameValueAt", 2),
    ("getVariableLabelAt", 1),
    ("hide", 0),
    ("initCore", 0),
    ("isAnimating", 0),
    ("isAsOriginalScale", 0),
    ("isCharaProfileAvailable", 0),
    ("isHidden", 0),
    ("isLoopTimeline", 1),
    ("isModified", 0),
    ("isRecordingAPILog", 0),
    ("isReplayingAPILog", 0),
    ("isTimelinePlaying", 1),
    ("pass", 0),
    ("playTimeline", 2),
    ("progress", 1),
    ("setAPILog", 1),
    ("setAsOriginalScale", 1),
    ("setBlinkEnabled", 1),
    ("setBustScale", 1),
    ("setColor", 3),
    ("setCoord", 4),
    ("setGrayscale", 3),
    ("setHairScale", 1),
    ("setMeshDivisionRatio", 1),
    ("setOuterForce", 5),
    ("setOuterRot", 3),
    ("setPartsScale", 1),
    ("setQueuing", 1),
    ("setRot", 3),
    ("setScale", 3),
    ("setSmoothing", 1),
    ("setStereovisionEnabled", 1),
    ("setStereovisionParallaxRatio", 1),
    ("setStereovisionRenderScreen", 1),
    ("setStereovisionVolume", 1),
    ("setTimelineBlendRatio", 5),
    ("setVariable", 4),
    ("setVariableDiff", 5),
    ("show", 0),
    ("skip", 0),
    ("startRecordAPILog", 0),
    ("startReplayAPILog", 0),
    ("startWind", 5),
    ("step", 0),
    ("stopRecordAPILog", 0),
    ("stopReplayAPILog", 0),
    ("stopTimeline", 1),
    ("stopWind", 0),
];
pub fn method_arity(name: &str) -> Option<usize> {
    PLAYER_METHODS
        .binary_search_by(|(key, _)| key.cmp(&name))
        .ok()
        .map(|i| PLAYER_METHODS[i].1)
}
fn size(v: usize) -> V {
    V::Int(v as i64)
}
fn string(v: Option<&String>) -> V {
    V::String(v.cloned().unwrap_or_default())
}
fn word(v: &V) -> Result<u32> {
    if v.scalar()? < 0. {
        Ok(v.signed()? as u32)
    } else {
        v.uint(u32::MAX)
    }
}
impl Player {
    pub fn supports(name: &str) -> bool {
        method_arity(name).is_some()
    }
    pub fn get_coord(&self) -> [f32; 2] {
        [self.view.x, self.view.y]
    }
    pub fn set_coord(&mut self, x: f32, y: f32, d: f32, e: f32) -> Result<()> {
        trace!(self, "SetCoord {x:.6} {y:.6} {d:.6} {e:.6}");
        self.coord
            .set_command(Command::eased([x, y, 0., 0.], d, e)?, self.queuing)?;
        self.dirty = true;
        Ok(())
    }
    pub fn get_scale(&self) -> f32 {
        self.view.scale
    }
    pub fn set_scale(&mut self, v: f32, d: f32, e: f32) -> Result<()> {
        trace!(self, "SetScale {v:.6} {d:.6} {e:.6}");
        self.scale.set(v, d, e, self.queuing)?;
        self.dirty = true;
        Ok(())
    }
    pub fn get_rot(&self) -> f32 {
        self.view.rot
    }
    pub fn set_rot(&mut self, v: f32, d: f32, e: f32) -> Result<()> {
        trace!(self, "SetRot {v:.6} {d:.6} {e:.6}");
        self.rot.set(v, d, e, self.queuing)?;
        self.dirty = true;
        Ok(())
    }
    pub fn get_outer_rot(&self) -> f32 {
        self.outer_rot.get()
    }
    pub fn set_outer_rot(&mut self, v: f32, d: f32, e: f32) -> Result<()> {
        trace!(self, "SetOuterRot {v:.6} {d:.6} {e:.6}");
        self.outer_rot.set(v, d, e, self.queuing)?;
        self.dirty = true;
        Ok(())
    }
    pub fn get_grayscale(&self) -> f32 {
        self.view.grayscale
    }
    pub fn set_grayscale(&mut self, v: f32, d: f32, e: f32) -> Result<()> {
        trace!(self, "SetGrayscale {v:.6} {d:.6} {e:.6}");
        // Grayscale alone does not request a zero-time controller pass.
        self.grayscale.set(v, d, e, self.queuing)
    }
    pub fn get_color(&self) -> u32 {
        u32::from_be_bytes(self.view.color.map(|v| v as u8))
    }
    pub fn set_color(&mut self, v: u32, d: f32, e: f32) -> Result<()> {
        trace!(self, "SetColor {} {d:.6} {e:.6}", v as i32);
        self.color.set_command(
            Command::eased(v.to_be_bytes().map(f32::from), d, e)?,
            self.queuing,
        )?;
        self.dirty = true;
        Ok(())
    }
    pub fn set_mesh_division_ratio(&mut self, v: f32) -> Result<()> {
        if finite(v)? < 0. {
            return Err(Error::Invalid("negative PSB mesh ratio"));
        }
        self.mesh = v;
        self.display_pending = true;
        Ok(())
    }
    pub fn get_mesh_division_ratio(&self) -> f32 {
        self.mesh
    }
    pub fn set_hair_scale(&mut self, v: f32) -> Result<()> {
        self.scales[1] = finite(v)?;
        Ok(())
    }
    pub fn set_bust_scale(&mut self, v: f32) -> Result<()> {
        self.scales[0] = finite(v)?;
        Ok(())
    }
    pub fn set_parts_scale(&mut self, v: f32) -> Result<()> {
        self.scales[2] = finite(v)?;
        Ok(())
    }
    pub fn get_hair_scale(&self) -> f32 {
        self.scales[1]
    }
    pub fn get_bust_scale(&self) -> f32 {
        self.scales[0]
    }
    pub fn get_parts_scale(&self) -> f32 {
        self.scales[2]
    }
    pub fn get_smoothing(&self) -> bool {
        self.smoothing
    }
    pub fn set_smoothing(&mut self, on: bool) {
        self.smoothing = on;
    }
    pub fn get_queuing(&self) -> bool {
        self.queuing
    }
    pub fn set_queuing(&mut self, on: bool) {
        self.queuing = on;
    }
    pub fn get_blink_enabled(&self) -> bool {
        self.eyes.enabled()
    }
    pub fn set_blink_enabled(&mut self, on: bool) {
        self.eyes.set_enabled(on);
    }
    pub fn is_as_original_scale(&self) -> bool {
        self.original
    }
    pub fn set_as_original_scale(&mut self, on: bool) {
        self.original = on;
    }
    pub fn stereovision(&self) -> StereoSettings {
        self.stereo.settings
    }
    pub fn set_stereovision(&mut self, settings: StereoSettings) -> Result<()> {
        finite(settings.volume)?;
        finite(settings.parallax)?;
        self.stereo.settings = settings;
        Ok(())
    }
    pub fn start_wind(
        &mut self,
        start: f32,
        goal: f32,
        speed: f32,
        low: f32,
        high: f32,
    ) -> Result<()> {
        self.physics.start_wind([start, goal, speed, low, high])
    }
    pub fn stop_wind(&mut self) {
        self.physics.stop_wind();
    }
    pub fn set_outer_force(&mut self, name: &str, x: f32, y: f32, d: f32, e: f32) -> Result<()> {
        valid_name(name)?;
        trace!(self, "SetOuterForce {name} {x:.6} {y:.6} {d:.6} {e:.6}");
        self.physics.set_force(name, [x, y], d, e, self.queuing)?;
        self.dirty = true;
        Ok(())
    }
    pub fn get_outer_force(&self, name: &str) -> [f32; 2] {
        self.physics.force(name)
    }
    pub fn get_state(&self, key: &str) -> f32 {
        match key {
            "coordX" => self.view.x,
            "coordY" => self.view.y,
            "scale" => self.get_scale(),
            "rot" => self.get_rot(),
            "colorR" => self.get_color().to_be_bytes()[0] as f32,
            "colorG" => self.get_color().to_be_bytes()[1] as f32,
            _ => 0.,
        }
    }
    pub fn call(&mut self, name: &str, args: &[V]) -> Result<V> {
        let arity = method_arity(name).ok_or(Error::Unsupported("PSB player method"))?;
        if args.len() != arity
            && !(matches!(name, "getCoord" | "getOuterForce") && args.len() == arity + 2)
        {
            return Err(Error::Invalid("PSB player argument count"));
        }
        let arg = |i: usize| args.get(i).ok_or(Error::Invalid("missing player argument"));
        let n = |i| arg(i)?.finite();
        let i = |idx| arg(idx)?.uint(u32::MAX).map(|v| v as usize);
        let s = |idx| arg(idx)?.as_str().and_then(valid_name);
        let b = |idx| arg(idx)?.flag_or(false);
        let meta = &self.layout.meta;
        match name {
            "addUserDefinedVariable" => self.add_user_defined_variable(s(0)?)?,
            "countCharaProfiles" => return Ok(size(meta.markers.len())),
            "countDiffTimelines" => return Ok(size(meta.diff.len())),
            "countMainTimelines" => return Ok(size(meta.main.len())),
            "countPlayingTimelines" => return Ok(size(self.active.len())),
            "countVariableFrameAt" => {
                return Ok(size(
                    meta.variables.get(i(0)?).map_or(0, |v| v.frames.len()),
                ))
            }
            "countVariables" => return Ok(size(meta.variables.len())),
            "fadeInTimeline" => self.fade_in_timeline(s(0)?, n(1)?, n(2)?)?,
            "fadeOutTimeline" => self.fade_out_timeline(s(0)?, n(1)?, n(2)?)?,
            "getBlinkEnabled" => return Ok(V::Bool(self.get_blink_enabled())),
            "getBustScale" => return Ok(V::num(self.get_bust_scale())),
            "getCharaHeight" => return Ok(V::num(meta.height)),
            "getCharaProfile" => return Ok(V::num(meta.profile(s(0)?, self.original))),
            "getCharaProfileLabelAt" => {
                return Ok(string(meta.markers.get(i(0)?).map(|m| &m.label)))
            }
            "getColor" => return Ok(V::Int(self.get_color() as i64)),
            "getCoord" => return Ok(V::nums(self.get_coord())),
            "getDiffTimelineLabelAt" => return Ok(string(meta.diff.get(i(0)?))),
            "getGrayscale" => return Ok(V::num(self.get_grayscale())),
            "getHairScale" => return Ok(V::num(self.get_hair_scale())),
            "getMainTimelineLabelAt" => return Ok(string(meta.main.get(i(0)?))),
            "getMeshDivisionRatio" => return Ok(V::num(self.mesh)),
            "getOuterForce" => return Ok(V::nums(self.get_outer_force(s(0)?))),
            "getOuterRot" => return Ok(V::num(self.get_outer_rot())),
            "getPartsScale" => return Ok(V::num(self.get_parts_scale())),
            "getPlayingTimelineFlagsAt" => {
                return Ok(V::Int(self.playing_timeline_flags_at(i(0)?) as i64))
            }
            "getPlayingTimelineLabelAt" => {
                return Ok(V::String(self.playing_timeline_label_at(i(0)?)))
            }
            "getQueuing" => return Ok(V::Bool(self.queuing)),
            "getRot" => return Ok(V::num(self.get_rot())),
            "getScale" => return Ok(V::num(self.get_scale())),
            "getSmoothing" => return Ok(V::Bool(self.smoothing)),
            "getState" => return Ok(V::num(self.get_state(s(0)?))),
            "getStereovisionEnabled" => return Ok(V::Bool(self.stereo.settings.enabled)),
            "getStereovisionParallaxRatio" => return Ok(V::num(self.stereo.settings.parallax)),
            "getStereovisionRenderScreen" => return Ok(V::Int(self.stereo.settings.screen as i64)),
            "getStereovisionVolume" => return Ok(V::num(self.stereo.settings.volume)),
            "getSuitableClearColor" => return Ok(V::Int(meta.clear_color as i64)),
            "getTimelineBlendRatio" => return Ok(V::num(self.get_timeline_blend_ratio(s(0)?))),
            "getTimelineTotalFrameCount" => {
                return Ok(V::num(self.get_timeline_total_frame_count(s(0)?)))
            }
            "getVariable" => return Ok(V::num(self.get_variable(s(0)?))),
            "getVariableDiff" => return Ok(V::num(self.get_variable_diff(s(0)?, s(1)?))),
            "getVariableFrameLabelAt" | "getVariableFrameValueAt" => {
                let (a, b) = (i(0)?, i(1)?);
                let marker = meta.variables.get(a).and_then(|v| v.frames.get(b));
                return Ok(if name == "getVariableFrameLabelAt" {
                    string(marker.map(|m| &m.label))
                } else {
                    V::num(marker.map_or(0., |m| m.value))
                });
            }
            "getVariableLabelAt" => return Ok(string(meta.variables.get(i(0)?).map(|v| &v.label))),
            "hide" => self.hide(),
            "initCore" => self.init_core()?,
            "isAnimating" => return Ok(V::Bool(self.is_animating())),
            "isAsOriginalScale" => return Ok(V::Bool(self.original)),
            "isCharaProfileAvailable" => return Ok(V::Bool(meta.has_profile)),
            "isHidden" => return Ok(V::Bool(self.hidden)),
            "isLoopTimeline" => return Ok(V::Bool(self.is_loop_timeline(s(0)?))),
            "isModified" => return Ok(V::Bool(self.is_modified())),
            "isTimelinePlaying" => return Ok(V::Bool(self.is_timeline_playing(s(0)?))),
            "pass" => self.pass()?,
            "playTimeline" => self.play_timeline(s(0)?, arg(1)?.uint(u32::MAX)?)?,
            "progress" => self.progress(n(0)?)?,
            "setAsOriginalScale" => self.set_as_original_scale(b(0)?),
            "setBlinkEnabled" => self.set_blink_enabled(b(0)?),
            "setBustScale" => self.set_bust_scale(n(0)?)?,
            "setColor" => self.set_color(word(arg(0)?)?, n(1)?, n(2)?)?,
            "setCoord" => self.set_coord(n(0)?, n(1)?, n(2)?, n(3)?)?,
            "setGrayscale" => self.set_grayscale(n(0)?, n(1)?, n(2)?)?,
            "setHairScale" => self.set_hair_scale(n(0)?)?,
            "setMeshDivisionRatio" => self.set_mesh_division_ratio(n(0)?)?,
            "setOuterForce" => self.set_outer_force(s(0)?, n(1)?, n(2)?, n(3)?, n(4)?)?,
            "setOuterRot" => self.set_outer_rot(n(0)?, n(1)?, n(2)?)?,
            "setPartsScale" => self.set_parts_scale(n(0)?)?,
            "setQueuing" => self.set_queuing(b(0)?),
            "setRot" => self.set_rot(n(0)?, n(1)?, n(2)?)?,
            "setScale" => self.set_scale(n(0)?, n(1)?, n(2)?)?,
            "setSmoothing" => self.set_smoothing(b(0)?),
            "setStereovisionEnabled" => self.stereo.settings.enabled = b(0)?,
            "setStereovisionParallaxRatio" => self.stereo.settings.parallax = n(0)?,
            "setStereovisionRenderScreen" => {
                self.stereo.settings.screen = arg(0)?.uint(u32::MAX)?
            }
            "setStereovisionVolume" => self.stereo.settings.volume = n(0)?,
            "setTimelineBlendRatio" => {
                self.set_timeline_blend_ratio(s(0)?, n(1)?, n(2)?, n(3)?, b(4)?)?
            }
            "setVariable" => self.set_variable(s(0)?, n(1)?, n(2)?, n(3)?)?,
            "setVariableDiff" => self.set_variable_diff(s(0)?, s(1)?, n(2)?, n(3)?, n(4)?)?,
            "show" => self.show(),
            "skip" => self.skip()?,
            "startWind" => self.start_wind(n(0)?, n(1)?, n(2)?, n(3)?, n(4)?)?,
            "step" => self.step()?,
            "stopTimeline" => self.stop_timeline(s(0)?)?,
            "stopWind" => self.stop_wind(),
            "clearAPILog" => self.log = ApiLog::default(),
            "getAPILog" => return Ok(V::String(self.log.get()?)),
            "setAPILog" => self.log.set(arg(0)?.as_str()?)?,
            "isRecordingAPILog" => return Ok(V::Bool(self.log.recording())),
            "isReplayingAPILog" => return Ok(V::Bool(self.log.replaying())),
            "startRecordAPILog" => self.log.start_record(),
            "startReplayAPILog" => self.log.start_replay(),
            "stopRecordAPILog" | "stopReplayAPILog" => self.log.stop(),
            _ => return Err(Error::Unsupported("PSB player method")),
        }
        Ok(V::Null)
    }
}
