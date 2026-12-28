// SPDX-License-Identifier: GPL-3.0-or-later
//! In-memory, asymmetric, procedurally generated textures. The fixtures
//! exercise whole-frame blend groups even without any external models.
use serica::{
    motion::{Atlas, Icon, Screen, Texture},
    Model, Player, Result, Value as V,
};
use std::{collections::BTreeMap, sync::Arc};

pub const WIDTH: u32 = 97;
pub const HEIGHT: u32 = 81;
const SIDE: u32 = 32;
pub const GROUPS: &[u32] = &[
    0, 1, 2, 3, 4, 256, 257, 258, 259, 260, 261, 262, 263, 264, 265, 266, 267, 268, 269,
];
#[derive(Clone, Copy, Debug)]
pub enum Case {
    Blend(u32),
    Edges,
    Stencil,
    Gradient,
    Warp,
}
impl Case {
    pub fn name(self) -> String {
        match self {
            Self::Blend(mode) => format!("mode_{mode}"),
            Self::Edges => "asymmetric_alpha".into(),
            Self::Stencil => "stencil".into(),
            Self::Gradient => "corner_tint".into(),
            Self::Warp => "curved_patch".into(),
        }
    }
}
pub fn variants() -> impl Iterator<Item = Case> {
    [Case::Edges, Case::Stencil, Case::Warp, Case::Gradient]
        .into_iter()
        .chain(GROUPS.iter().copied().map(Case::Blend))
}
fn dict<const N: usize>(pairs: [(&str, V); N]) -> V {
    V::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}
fn text(s: &str) -> V {
    V::String(s.to_owned())
}
fn atlas(layer: u32) -> Atlas {
    let mut pixels = Vec::with_capacity((SIDE * SIDE * 4) as usize);
    for row in 0..SIDE {
        for col in 0..SIDE {
            let dx = col as f32 - 14.;
            let dy = row as f32 - 17.;
            let opacity = ((14.5 - (dx * dx + dy * dy).sqrt()) * 90.).clamp(0., 255.) as u8;
            let rgba = match layer {
                0 => [
                    (17 + col * 7) as u8,
                    (239 - row * 5) as u8,
                    if (row / 5 + col / 4) % 2 == 0 {
                        79
                    } else {
                        221
                    },
                    255,
                ],
                1 => [
                    if col < 15 { 249 } else { 30 },
                    if row < 9 { 27 } else { 181 },
                    (43 + row * 5) as u8,
                    opacity,
                ],
                _ => [
                    (230 - row * 4) as u8,
                    (51 + col * 5) as u8,
                    if (col + row) % 5 == 0 { 240 } else { 120 },
                    159,
                ],
            };
            pixels.extend(rgba);
        }
    }
    let image = Texture {
        width: SIDE,
        height: SIDE,
        truncated_width: SIDE,
        truncated_height: SIDE,
        chunk_index: layer,
        kind: "RGBA8".into(),
        rgba: pixels,
        bc3: vec![],
    };
    let icon = Icon {
        width: SIDE,
        height: SIDE,
        origin_x: (SIDE / 2) as f64,
        origin_y: (SIDE / 2) as f64,
        ..Icon::default()
    };
    Atlas {
        texture: image,
        icons: BTreeMap::from([("region".into(), icon)]),
    }
}
fn layer(name: &str, source: &str, case: Case, depth: i64) -> V {
    let mode = match case {
        Case::Blend(m) => m,
        _ => 0,
    };
    let mut c = BTreeMap::from([
        ("src".to_owned(), text(source)),
        ("icon".to_owned(), text("region")),
        ("bm".to_owned(), V::Int((mode | 16) as i64)),
        (
            "coord".to_owned(),
            V::Array(vec![V::Int(0), V::Int(0), V::Int(depth)]),
        ),
        ("zx".to_owned(), V::Real(WIDTH as f64 / SIDE as f64)),
        ("zy".to_owned(), V::Real(HEIGHT as f64 / SIDE as f64)),
    ]);
    if mode == 268 {
        c.insert("bp".into(), V::Int(-7));
    }
    if mode == 269 {
        c.insert("bp".into(), V::Real(0.065));
    }
    if matches!(case, Case::Gradient) {
        c.insert(
            "color".into(),
            V::Array(
                [0x207080ff, 0xe0802567, 0x80104699, 0x2060ffef]
                    .into_iter()
                    .map(V::Int)
                    .collect(),
            ),
        );
    }
    let warp = matches!(case, Case::Warp);
    if warp {
        let mut net = Vec::new();
        for row in 0..4 {
            for col in 0..4 {
                let bulge = if row == 1 && col == 2 { 0.15 } else { 0. };
                net.extend([
                    V::Real(col as f64 / 3. + bulge),
                    V::Real(row as f64 / 3. - bulge * 0.6),
                ]);
            }
        }
        c.insert(
            "mesh".into(),
            dict([("bp", V::Array(net)), ("cc", V::Null)]),
        );
    }
    let frame = dict([
        ("time", V::Int(0)),
        ("type", V::Int(1)),
        ("content", V::Object(c)),
    ]);
    dict([
        ("type", V::Int(0)),
        ("coordinate", V::Int(0)),
        ("label", text(name)),
        ("meshTransform", V::Int(i64::from(warp))),
        ("meshDivision", V::Int(8)),
        ("frameList", V::Array(vec![frame])),
        ("children", V::Array(vec![])),
    ])
}
fn stencil() -> V {
    let frame = dict([
        ("time", V::Int(0)),
        ("type", V::Int(1)),
        (
            "content",
            dict([("src", text("blank")), ("icon", text("32:32:16:16"))]),
        ),
    ]);
    dict([
        ("type", V::Int(12)),
        ("label", text("clip")),
        ("coordinate", V::Int(0)),
        ("stencilType", V::Int(5)),
        (
            "stencilCompositeMaskLayerList",
            V::Array(vec![text("shape")]),
        ),
        ("frameList", V::Array(vec![frame])),
        (
            "children",
            V::Array(vec![layer("inside", "ink", Case::Blend(0), 1)]),
        ),
    ])
}
pub fn model(case: Case) -> Arc<Model> {
    let layers = match case {
        Case::Stencil => vec![layer("shape", "edge", Case::Edges, 0), stencil()],
        Case::Edges | Case::Warp => vec![layer("shape", "edge", case, 0)],
        _ => vec![
            layer("base", "base", Case::Blend(0), 0),
            layer("overlay", "ink", case, 1),
        ],
    };
    let motion = dict([("layer", V::Array(layers)), ("parameter", V::Array(vec![]))]);
    let object = dict([("probe", dict([("motion", dict([("test", motion)]))]))]);
    Arc::new(Model {
        base_chara: "probe".into(),
        base_motion: "test".into(),
        object,
        screen: Screen {
            width: WIDTH,
            height: HEIGHT,
            ..Screen::default()
        },
        sources: BTreeMap::from([
            ("base".into(), atlas(0)),
            ("edge".into(), atlas(1)),
            ("ink".into(), atlas(2)),
        ]),
        ..Model::default()
    })
}
pub fn synthetic_step(p: &mut Player, index: usize) -> Result<&'static str> {
    let name = match index {
        0 => "cold",
        1 => "repeat",
        2 => {
            p.set_coord(0.125, -0.25, 0., 0.)?;
            p.set_rot(0.018, 0., 0.)?;
            "fractional"
        }
        _ => {
            p.set_scale(0.875, 0., 0.)?;
            p.set_color(0x636d80cb, 0., 0.)?;
            p.set_grayscale(0.37, 0., 0.)?;
            "tint"
        }
    };
    p.progress(0.)?;
    Ok(name)
}
pub fn archive_step(p: &mut Player, index: usize) -> Result<&'static str> {
    let name = match index {
        0 => {
            p.show();
            p.set_blink_enabled(false);
            p.set_scale(0.52, 0., 0.)?;
            p.set_coord(-75., 230., 0., 0.)?;
            p.progress(0.)?;
            let defs = &p.model().primary_archive().timelines;
            let idle = defs
                .iter()
                .find(|d| d.label == "待機")
                .or_else(|| defs.iter().find(|d| d.loops()));
            if let Some(label) = idle.map(|t| t.label.clone()) {
                p.play_timeline(&label, 3)?;
            }
            "cold"
        }
        1 => "repeat",
        2 => {
            p.set_variable("face_mouth", 20., 0., 0.)?;
            "mouth"
        }
        3 => {
            p.set_variable("face_talk", 5., 5., 0.)?;
            "speech"
        }
        4 => {
            p.set_variable("head_LR", -7., 3., 0.)?;
            "turn"
        }
        5 => {
            p.step()?;
            "step"
        }
        6 => {
            p.skip()?;
            "skip"
        }
        7 => "zero",
        8 => {
            p.pass()?;
            "pass"
        }
        9 => {
            p.set_variable("face_talk", 0., 2., 0.)?;
            "close"
        }
        10 => {
            p.set_coord(21.25, 86.5, 0., 0.)?;
            "move"
        }
        11 => {
            p.set_rot(0.018, 0., 0.)?;
            "rotate"
        }
        12 => {
            p.set_grayscale(0.37, 0., 0.)?;
            p.set_color(0x627180d4, 0., 0.)?;
            "tint"
        }
        13 => {
            let snap = p.capture()?;
            p.restore(&snap)?;
            "restore"
        }
        _ => "continue",
    };
    if index != 1 && index != 13 {
        p.progress(if index == 7 { 0. } else { 0.5 })?;
    }
    Ok(name)
}
