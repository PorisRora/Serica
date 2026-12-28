// SPDX-License-Identifier: GPL-3.0-or-later
use crate::value::control_scalar;
use crate::{finite, motion_variable_ranges, valid_name, Error, Model, Pose, Result, Value as V};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
struct Clamp {
    x: String,
    y: String,
    min: f32,
    span: f32,
    circular: bool,
    mirror_x: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Marker {
    pub label: String,
    pub value: f32,
}
#[derive(Clone, Debug, Default)]
pub struct Variable {
    pub label: String,
    pub frames: Vec<Marker>,
}
#[derive(Clone, Debug, Default)]
pub struct PlayerMetadata {
    pub variables: Vec<Variable>,
    pub main: Vec<String>,
    pub diff: Vec<String>,
    pub markers: Vec<Marker>,
    pub has_profile: bool,
    pub height: f32,
    pub clear_color: u32,
    scale: f32,
    clamps: Vec<Clamp>,
    mirror_patterns: Vec<String>,
}
impl PlayerMetadata {
    pub fn new(model: &Model) -> Result<Self> {
        let model = model.primary_archive();
        let md = &model.metadata;
        let [r, g, b, _] = model.clear_color;
        let mut out = Self {
            scale: finite(model.scale as f32)?,
            clear_color: u32::from_be_bytes([r, g, b, 0]),
            ..Self::default()
        };
        if control_scalar(md.field("mirror"))? != 0. {
            let items = md.field("mirrorControl").field("variableMatchList");
            if !items.is_null() {
                if items.as_array()?.len() > 4096 {
                    return Err(Error::Limit("PSB mirror patterns"));
                }
                for item in items.array() {
                    out.mirror_patterns
                        .push(valid_name(item.as_str()?)?.to_owned());
                }
            }
        }
        let clamps = md.field("clampControl");
        if !clamps.is_null() && clamps.as_array()?.len() > 4096 {
            return Err(Error::Limit("PSB clamps"));
        }
        for row in clamps.array() {
            row.as_object()?;
            if control_scalar(row.field("enabled"))? == 0. {
                continue;
            }
            let V::Int(kind) = row.field("type") else {
                return Err(Error::Invalid("PSB clamp type"));
            };
            let min = row.required("min")?;
            let max = row.required("max")?;
            if *kind != 0 && *kind != 1 {
                continue;
            }
            let min = control_scalar(min)?;
            let span = finite(control_scalar(max)? - min)?;
            let axis = |name, alias| -> Result<String> {
                let s = valid_name(row.get(name).unwrap_or_else(|| row.field(alias)).as_str()?)?;
                if s.is_empty() {
                    return Err(Error::Invalid("PSB clamp axis"));
                }
                Ok(s.to_owned())
            };
            let (x, y) = (axis("var_lr", "labelX")?, axis("var_ud", "labelY")?);
            if span != 0. {
                let mirror_x = out.mirrored(&x);
                out.clamps.push(Clamp {
                    x,
                    y,
                    min,
                    span,
                    circular: *kind == 1,
                    mirror_x,
                });
            }
        }
        for t in &model.timelines {
            if t.diff == 0 {
                out.main.push(t.label.clone());
            } else {
                out.diff.push(t.label.clone());
            }
        }
        if let Some(profile @ V::Object(_)) = md.get("charaProfile") {
            out.has_profile = true;
            out.height = control_scalar(profile.field("height"))?;
            let markers = profile
                .get("pixelMarker")
                .unwrap_or_else(|| profile.field("profile"));
            for (name, v) in markers.object() {
                out.markers.push(Marker {
                    label: name.clone(),
                    value: control_scalar(v)?,
                });
            }
        }
        let mut groups: Vec<Vec<&[V]>> = Vec::new();
        let mut indices = BTreeMap::new();
        for v in md.field("variableList").array() {
            let key = v.field("label").text();
            let idx = *indices.entry(key).or_insert_with(|| {
                groups.push(Vec::new());
                out.variables.push(Variable {
                    label: key.to_owned(),
                    frames: vec![],
                });
                out.variables.len() - 1
            });
            groups[idx].push(v.field("frameList").array());
        }
        for (var, group) in out.variables.iter_mut().zip(groups) {
            for frames in group.into_iter().rev() {
                for f in frames {
                    let value = control_scalar(f.get("frame").unwrap_or_else(|| f.field("value")))?;
                    var.frames.push(Marker {
                        label: f.field("label").text().to_owned(),
                        value,
                    });
                }
            }
        }
        Ok(out)
    }
    pub fn profile(&self, name: &str, original: bool) -> f32 {
        let Ok(idx) = self
            .markers
            .binary_search_by(|v| v.label.as_str().cmp(name))
        else {
            return 0.;
        };
        let v = self.markers[idx].value;
        if original && self.scale > 0. {
            v / self.scale
        } else {
            v
        }
    }
    fn mirrored(&self, name: &str) -> bool {
        self.mirror_patterns
            .iter()
            .any(|s| name.contains(s.as_str()))
    }
    pub(crate) fn clamps_depend_on(&self, outputs: &BTreeMap<String, f32>) -> bool {
        !outputs.is_empty()
            && self
                .clamps
                .iter()
                .any(|c| outputs.contains_key(&c.x) || outputs.contains_key(&c.y))
    }
    pub fn reflect_clamps(&self, pose: &mut Pose) -> Result<()> {
        // Freeze only the paired inputs. An overlapping pair always reads the
        // logical value before any earlier clamp or mirror has written it.
        let value = |name: &str| pose.variables.get(name).copied().unwrap_or(0.);
        let mut inline = [[0.; 2]; 8];
        let mut heap;
        let inputs = if self.clamps.len() <= inline.len() {
            &mut inline[..self.clamps.len()]
        } else {
            heap = vec![[0.; 2]; self.clamps.len()];
            heap.as_mut_slice()
        };
        for (dst, c) in inputs.iter_mut().zip(&self.clamps) {
            *dst = [value(&c.x), value(&c.y)];
        }
        if !self.mirror_patterns.is_empty() {
            for (k, v) in &mut pose.variables {
                if self.mirrored(k) {
                    *v = -*v;
                }
            }
        }
        for (c, &[a, b]) in self.clamps.iter().zip(inputs.iter()) {
            let mut x = 2. * ((a - c.min) / c.span) - 1.;
            let mut y = 2. * ((b - c.min) / c.span) - 1.;
            if x != 0. && y != 0. {
                if !c.circular {
                    let ratio = (x / y).abs();
                    let t = if ratio > 1. { 1. / ratio } else { ratio };
                    let inv = 1. / (t * t + 1.).sqrt();
                    x *= inv;
                    y *= inv;
                    let r = (x * x + y * y).sqrt();
                    let half_pi = std::f64::consts::FRAC_PI_2;
                    let sine = if r == 0. {
                        half_pi as f32
                    } else {
                        ((r as f64 * half_pi) as f32).sin() / r
                    };
                    let cosine = 1. - ((t as f64 * half_pi) as f32).cos();
                    let factor = cosine * (sine - 1.) + 1.;
                    x *= factor;
                    y *= factor;
                } else if (x * x + y * y).sqrt() > 1. {
                    let angle = y.atan2(x);
                    x = angle.cos();
                    y = angle.sin();
                }
            }
            x = finite(c.min + c.span * ((x + 1.) * 0.5))?;
            y = finite(c.min + c.span * ((y + 1.) * 0.5))?;
            for (k, v) in [(&c.x, if c.mirror_x { -x } else { x }), (&c.y, y)] {
                if let Some(slot) = pose.variables.get_mut(k) {
                    *slot = v;
                } else {
                    pose.variables.insert(k.clone(), v);
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StereoSettings {
    pub enabled: bool,
    pub volume: f32,
    pub parallax: f32,
    pub screen: u32,
}
impl Default for StereoSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            volume: 1.,
            parallax: 0.2,
            screen: 0,
        }
    }
}
#[derive(Clone, Debug, Default)]
struct Binding {
    range: [f32; 2],
    eyes: [[f32; 2]; 2],
}
#[derive(Clone, Debug, Default)]
pub(crate) struct Stereo {
    pub settings: StereoSettings,
    mirrored: bool,
    bindings: BTreeMap<String, Binding>,
    cached: Option<[f32; 2]>,
}
impl Stereo {
    pub fn new(model: &Model, pose: &Pose) -> Result<Self> {
        let mut out = Self::default();
        let md = &model.primary_archive().metadata;
        let names = md
            .field("stereovisionControl")
            .field("variableMatchList")
            .array();
        if md.field("format").text() != "emote" || names.is_empty() {
            return Ok(out);
        }
        let ranges = motion_variable_ranges(model, pose)?;
        for v in names {
            let V::String(name) = v else { continue };
            if let Some(&range) = ranges.get(name) {
                if range[0] < range[1] {
                    out.bindings.insert(
                        name.clone(),
                        Binding {
                            range,
                            ..Binding::default()
                        },
                    );
                }
            }
        }
        out.mirrored = md.field("mirror").flag();
        Ok(out)
    }
    /// The eye selected by screen changes immediately. The projection itself
    /// is buffered until progress, so a save between setters and that tick
    /// must keep the already published eyes.
    pub fn projection_pending(&self, has_second: bool) -> bool {
        !self.bindings.is_empty()
            && (self.settings.enabled != has_second
                || (has_second
                    && self.cached != Some([self.settings.parallax, self.settings.volume])))
    }
    pub fn apply(&mut self, primary: &mut Pose, second: &mut Option<Pose>) -> Result<()> {
        if !self.settings.enabled || self.bindings.is_empty() {
            *second = None;
            return Ok(());
        }
        let inputs = [self.settings.parallax, self.settings.volume];
        if self.cached != Some(inputs) {
            let shift = inputs[0] * inputs[1];
            for b in self.bindings.values_mut() {
                let [lower, upper] = b.range;
                let span = upper - lower;
                let eye_shift = shift * span;
                let eye_span = (1. - shift) * span;
                for (i, eye) in b.eyes.iter_mut().enumerate() {
                    let start = lower + eye_shift * (1 - i) as f32;
                    let width = (start + eye_span) - start;
                    let scale = finite((1. / span) * width)?;
                    *eye = [scale, finite(start - lower * scale)?];
                }
            }
            self.cached = Some(inputs);
        }
        let secondary = second.get_or_insert_with(Pose::default);
        secondary.sync(primary);
        for (name, b) in &self.bindings {
            let Some(v) = primary.variables.get_mut(name) else {
                continue;
            };
            let [a, bx] = b.eyes[self.mirrored as usize];
            let [c, d] = b.eyes[(!self.mirrored) as usize];
            if let Some(second) = secondary.variables.get_mut(name) {
                *second = finite(*v * c + d)?;
            }
            *v = finite(*v * a + bx)?;
        }
        Ok(())
    }
}
