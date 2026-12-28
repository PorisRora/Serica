// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    decode_psb_texture,
    document::read_document,
    texture::{bc3_size, rgba_size, MAX_DIMENSION},
    Document, Error, Object, ParseOptions, Result, Value,
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub origin_x: f64,
    pub origin_y: f64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Icon {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub origin_x: f64,
    pub origin_y: f64,
    pub zorder: Option<f64>,
}
#[derive(Clone, Debug, Default)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub truncated_width: u32,
    pub truncated_height: u32,
    pub chunk_index: u32,
    pub kind: String,
    pub rgba: Vec<u8>,
    pub bc3: Vec<u8>,
}
impl Texture {
    pub fn rgba_bytes(&self) -> Result<usize> {
        crate::psb_texture_rgba_bytes(self)
    }
}
#[derive(Clone, Debug, Default)]
pub struct Atlas {
    pub texture: Texture,
    pub icons: BTreeMap<String, Icon>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct KeyContent {
    pub value: f64,
    pub easing: f64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VariableKey {
    pub time: f64,
    pub kind: i32,
    pub content: Option<KeyContent>,
}
#[derive(Clone, Debug, Default)]
pub struct VariableTrack {
    pub label: String,
    pub frames: Vec<VariableKey>,
}
#[derive(Clone, Debug, Default)]
pub struct Timeline {
    pub label: String,
    pub diff: i32,
    pub last_time: f64,
    pub loop_begin: f64,
    pub loop_end: f64,
    pub variables: Vec<VariableTrack>,
}
impl Timeline {
    pub fn loops(&self) -> bool {
        let start = self.loop_begin as f32;
        start >= 0. && self.loop_end as f32 > start
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AtlasStorage {
    #[default]
    Decoded,
    RetainBc3,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ArchiveRole {
    #[default]
    Standalone,
    Primary,
    Library,
}

#[derive(Clone, Debug)]
pub struct Model {
    pub screen: Screen,
    pub scale: f64,
    pub clear_color: [u8; 4],
    pub base_chara: String,
    pub base_motion: String,
    pub sources: BTreeMap<String, Atlas>,
    pub timelines: Vec<Timeline>,
    pub metadata: Value,
    pub object: Value,
    pub easing: Vec<Value>,
    pub extra_chunks: Vec<Vec<u8>>,
    pub source_icon_renames: Value,
    pub archive_structure_bytes: usize,
    pub archives: Vec<Arc<Model>>,
}
impl Default for Model {
    fn default() -> Self {
        Self {
            screen: Screen::default(),
            scale: 1.,
            clear_color: [0; 4],
            base_chara: String::new(),
            base_motion: String::new(),
            sources: BTreeMap::new(),
            timelines: vec![],
            metadata: Value::Null,
            object: Value::Null,
            easing: vec![],
            extra_chunks: vec![],
            source_icon_renames: Value::Null,
            archive_structure_bytes: 0,
            archives: vec![],
        }
    }
}

pub fn read_psb_model(bytes: &[u8]) -> Result<Model> {
    Model::read(
        bytes,
        &ParseOptions::default(),
        AtlasStorage::Decoded,
        ArchiveRole::Standalone,
    )
}
impl Model {
    pub fn primary_archive(&self) -> &Self {
        self.archives.last().map(Arc::as_ref).unwrap_or(self)
    }
    pub fn has_base_motion(&self) -> bool {
        crate::has_base_motion(self)
    }
    /// Reuse immutable archives in registration order. The final archive
    /// supplies the metadata, while trees and atlas storage stay with their owners.
    pub fn compose(archives: Vec<Arc<Self>>) -> Result<Self> {
        if archives.is_empty() || archives.iter().any(|a| !a.archives.is_empty()) {
            return Err(Error::Invalid("empty or nested PSB archive group"));
        }
        if archives.len() > 1024 {
            return Err(Error::Limit("PSB archive count"));
        }
        let m = Self {
            archives,
            ..Self::default()
        };
        if !m.has_base_motion() {
            return Err(Error::Invalid("unresolved PSB base motion"));
        }
        Ok(m)
    }
    pub fn read(
        bytes: &[u8],
        options: &ParseOptions,
        storage: AtlasStorage,
        role: ArchiveRole,
    ) -> Result<Self> {
        let (doc, first) = read_document(bytes, options, true, None)?;
        Self::from_document(
            doc,
            storage,
            role,
            options.limits.max_file_bytes.max(256 << 20),
            &first,
        )
    }
    pub fn from_document(
        doc: Document,
        storage: AtlasStorage,
        role: ArchiveRole,
        mut atlas_budget: usize,
        first: &str,
    ) -> Result<Self> {
        let Document {
            root,
            mut chunks,
            extra_chunks,
            structure_bytes,
        } = doc;
        let Value::Object(mut root) = root else {
            return Err(Error::Invalid("PSB root"));
        };
        let mut m = Self {
            archive_structure_bytes: structure_bytes,
            extra_chunks,
            ..Self::default()
        };
        if let Some(screen) = root.get("screenSize") {
            screen.as_object()?;
            let axis = |key| -> Result<u32> {
                let Some(v) = screen.get(key) else {
                    return Ok(0);
                };
                if v.scalar()? <= 0. {
                    return Ok(0);
                }
                let n = v.uint(u32::MAX)?;
                if n > MAX_DIMENSION {
                    return Err(Error::Limit("PSB screen dimension"));
                }
                Ok(n)
            };
            m.screen = Screen {
                width: axis("width")?,
                height: axis("height")?,
                origin_x: screen
                    .get("originX")
                    .map(Value::scalar)
                    .transpose()?
                    .unwrap_or(0.),
                origin_y: screen
                    .get("originY")
                    .map(Value::scalar)
                    .transpose()?
                    .unwrap_or(0.),
            };
        }
        if let Some(easing) = root.remove("easing") {
            let Value::Array(curves) = easing else {
                return Err(Error::Invalid("PSB easing"));
            };
            m.easing = curves;
        }
        m.object = root
            .remove("object")
            .unwrap_or_else(|| Value::Object(Object::new()));
        m.source_icon_renames = root.remove("sourceIconRenameMap").unwrap_or_default();
        if role != ArchiveRole::Library {
            m.metadata = root
                .remove("metadata")
                .ok_or(Error::Invalid("PSB metadata"))?;
            let md = &m.metadata;
            m.scale = md.field("scale").scalar()?;
            if let Some(color) = md.get("suitableClearColor") {
                for (i, key) in ["r", "g", "b", "a"].into_iter().enumerate() {
                    if i == 3 && color.get(key).is_none() {
                        continue;
                    }
                    m.clear_color[i] = color.field(key).uint(255)? as u8;
                }
            }
            m.base_chara = md.field("base").field("chara").as_str()?.to_owned();
            m.base_motion = md.field("base").field("motion").as_str()?.to_owned();
            m.timelines = md
                .field("timelineControl")
                .as_array()?
                .iter()
                .map(timeline)
                .collect::<Result<_>>()?;
        }
        m.validate_objects()?;
        if role == ArchiveRole::Standalone && !m.has_base_motion() {
            return Err(Error::Invalid("missing PSB base motion"));
        }
        if let Some(sources) = root.get("source") {
            let spec = root.get("spec").map(Value::text).unwrap_or("");
            let entries = sources.as_object()?;
            let mut remaining = vec![0usize; chunks.len()];
            for src in entries.values() {
                if let Value::Chunk(i) = src.field("texture").field("pixel") {
                    *remaining
                        .get_mut(*i as usize)
                        .ok_or(Error::Invalid("texture chunk"))? += 1;
                }
            }
            for (name, src) in entries {
                let mut atlas = atlas_descriptor(src, first)?;
                let t = &mut atlas.texture;
                let size = rgba_size(t.width, t.height)?;
                atlas_budget = atlas_budget
                    .checked_sub(size)
                    .ok_or(Error::Limit("total PSB atlas bytes"))?;
                let idx = t.chunk_index as usize;
                let raw = chunks
                    .get_mut(idx)
                    .ok_or(Error::Invalid("PSB texture chunk"))?;
                remaining[idx] -= 1;
                if t.kind == "DXT5" && storage == AtlasStorage::RetainBc3 {
                    if raw.len() != bc3_size(t.width, t.height) {
                        return Err(Error::Invalid("BC3 length"));
                    }
                    t.bc3 = if remaining[idx] == 0 {
                        std::mem::take(raw)
                    } else {
                        raw.clone()
                    };
                } else if remaining[idx] == 0
                    && matches!(t.kind.as_str(), "RGBA8" | "RGBX8")
                    && matches!(
                        spec,
                        "common" | "and" | "ios" | "osx" | "ems" | "win" | "nx"
                    )
                {
                    if raw.len() != size {
                        return Err(Error::Invalid("PSB RGBA length"));
                    }
                    t.rgba = std::mem::take(raw);
                    if matches!(spec, "win" | "nx") {
                        crate::texture::swap_red_blue(&mut t.rgba);
                    }
                } else {
                    t.rgba = decode_psb_texture(t.width, t.height, &t.kind, spec, raw)?;
                    if remaining[idx] == 0 {
                        *raw = Vec::new();
                    }
                }
                m.sources.insert(name.to_owned(), atlas);
            }
        }
        if role == ArchiveRole::Standalone && m.sources.is_empty() {
            return Err(Error::Invalid("missing PSB atlas"));
        }
        Ok(m)
    }
    fn validate_objects(&self) -> Result<()> {
        for actor in self.object.as_object()?.values() {
            for motion in actor.field("motion").as_object()?.values() {
                for p in motion.field("parameter").as_array()? {
                    p.field("id").as_str()?;
                    for name in ["rangeBegin", "rangeEnd", "division"] {
                        p.field(name).scalar()?;
                    }
                }
                let mut stack = vec![motion.field("layer").as_array()?];
                while let Some(group) = stack.pop() {
                    for layer in group {
                        layer.field("type").signed()?;
                        layer.field("coordinate").signed()?;
                        for frame in layer.field("frameList").as_array()? {
                            frame.field("time").scalar()?;
                            frame.field("type").signed()?;
                            let content = frame.field("content");
                            if content.is_null() {
                                continue;
                            }
                            content.as_object()?;
                            let mesh = content.field("mesh");
                            if mesh.is_null() {
                                continue;
                            }
                            let bp = mesh.required("bp")?;
                            if !bp.is_null() {
                                for coord in bp.as_array()? {
                                    coord.scalar()?;
                                }
                            }
                            match mesh.required("cc")? {
                                Value::Null => (),
                                Value::Int(i)
                                    if *i >= 0 && (*i as u64) < self.easing.len() as u64 => {}
                                _ => return Err(Error::Invalid("PSB mesh easing index")),
                            }
                        }
                        let children = layer.field("children").as_array()?;
                        if !children.is_empty() {
                            stack.push(children);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
fn timeline(v: &Value) -> Result<Timeline> {
    let mut out = Timeline {
        label: v.field("label").as_str()?.to_owned(),
        diff: v.field("diff").signed()?,
        last_time: v.field("lastTime").scalar()?,
        loop_begin: v.field("loopBegin").scalar()?,
        loop_end: v.field("loopEnd").scalar()?,
        variables: vec![],
    };
    for row in v.field("variableList").as_array()? {
        let mut track = VariableTrack {
            label: row.field("label").as_str()?.to_owned(),
            frames: vec![],
        };
        for key in row.field("frameList").as_array()? {
            let time = key.field("time").scalar()?;
            if track.frames.last().is_some_and(|k| k.time > time) {
                return Err(Error::Invalid("unordered PSB variable frames"));
            }
            let data = key.required("content")?;
            let content = if data.is_null() {
                None
            } else {
                Some(KeyContent {
                    value: data.field("value").scalar()?,
                    easing: data.field("easing").scalar()?,
                })
            };
            track.frames.push(VariableKey {
                time,
                kind: key.field("type").signed()?,
                content,
            });
        }
        out.variables.push(track);
    }
    Ok(out)
}
fn atlas_descriptor(source: &Value, first: &str) -> Result<Atlas> {
    let d = source.field("texture");
    let kind = match d.field("type") {
        Value::Int(_) => first,
        v => v.as_str()?,
    };
    let u = |v: &Value| v.uint(u32::MAX);
    let width = u(d.field("width"))?;
    let height = u(d.field("height"))?;
    let tw = d
        .get("truncated_width")
        .map(u)
        .transpose()?
        .unwrap_or(width);
    let th = d
        .get("truncated_height")
        .map(u)
        .transpose()?
        .unwrap_or(height);
    if tw > width || th > height {
        return Err(Error::Invalid("PSB truncated texture size"));
    }
    let Value::Chunk(chunk_index) = d.field("pixel") else {
        return Err(Error::Invalid("PSB texture pixel"));
    };
    let texture = Texture {
        width,
        height,
        truncated_width: tw,
        truncated_height: th,
        chunk_index: *chunk_index,
        kind: kind.to_owned(),
        ..Texture::default()
    };
    let mut icons = BTreeMap::new();
    for (label, v) in source.field("icon").as_object()? {
        let meta = v.field("metadata");
        if !meta.is_null() {
            meta.as_object()?;
        }
        let icon = Icon {
            left: u(v.field("left"))?,
            top: u(v.field("top"))?,
            width: u(v.field("width"))?,
            height: u(v.field("height"))?,
            origin_x: v.field("originX").scalar()?,
            origin_y: v.field("originY").scalar()?,
            zorder: meta.get("zorder").map(Value::scalar).transpose()?,
        };
        if icon.left > width
            || icon.width > width - icon.left
            || icon.top > height
            || icon.height > height - icon.top
        {
            return Err(Error::Invalid("icon outside PSB atlas"));
        }
        icons.insert(label.to_owned(), icon);
    }
    Ok(Atlas { texture, icons })
}
