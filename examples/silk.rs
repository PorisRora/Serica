// SPDX-License-Identifier: GPL-3.0-or-later
//! Two views of one Serica frame. No external textures or model files.
//! Writes 96 RGB24 frames (1920 x 504, 24 fps) to stdout for an encoder.
use serica::{
    mesh::Point,
    motion::{Atlas, Icon, Screen, Texture},
    plan::Mesh,
    render, Actor, Model, Value as V,
};
use std::{
    collections::BTreeMap,
    f64::consts::TAU,
    io::{self, Write},
    sync::Arc,
};

const W: usize = 960;
const H: usize = 504;
const TW: u32 = 784;
const TH: u32 = 188;
const KEYS: i64 = 16;
const FRAMES: usize = 96;
type Color = [f64; 3];

fn mix(a: Color, b: Color, t: f64) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0., 1.))
}

fn curve(x: f64) -> f64 {
    (-x * x).exp()
}

fn object<const N: usize>(fields: [(&str, V); N]) -> V {
    V::Object(fields.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

// Paint fine threads and two brighter selvages in texture coordinates.
fn cloth(gold: bool) -> Atlas {
    let mut rgba = Vec::with_capacity((TW * TH * 4) as usize);
    for y in 0..TH {
        for x in 0..TW {
            let u = (f64::from(x) + 0.5) / f64::from(TW);
            let v = (f64::from(y) + 0.5) / f64::from(TH);
            let ridge = v + 0.19 * (TAU * u + v * 2.4).sin();
            let t = 0.78 * u + 0.22 * v;
            let c = mix([50., 174., 208.], [141., 135., 242.], t * 1.6);
            let c = mix(c, [240., 172., 203.], (t - 0.62) * 2.7);
            let c = if gold {
                mix(
                    [237., 111., 77.],
                    [255., 205., 113.],
                    0.48 + 0.51 * (3.7 * u + 4.2 * v).sin(),
                )
            } else {
                c
            };
            let glint = 0.86 * curve((ridge - 0.48) * 18.)
                + 0.68 * curve((ridge - 0.19) * 15.)
                + 0.37 * curve((ridge - 0.72) * 30.)
                + 0.4 * curve((v - 0.91 + 0.07 * (u * 8.).cos()) * 37.);
            let border = curve(v.min(1. - v) * 46.);
            let thread = 0.5 + 0.5 * (TAU * (v * 21. + u * 0.6)).cos();
            let ripple = 0.5 + 0.5 * (ridge * 17. - 2. * u).cos();
            let shade = mix(
                if gold {
                    [119., 44., 58.]
                } else {
                    [24., 39., 92.]
                },
                c,
                0.42 + 0.52 * ripple + 0.16 * thread,
            );
            let light = mix(
                shade,
                if gold {
                    [255., 227., 164.]
                } else {
                    [218., 248., 255.]
                },
                0.84 * glint + 0.8 * border + thread.powi(7) * 0.28,
            );
            let opacity = ((u * (1. - u) * 4.).sqrt() * 1.2).min(1.)
                * (0.32 + 0.47 * ripple + 0.44 * border + 0.27 * glint);
            let opacity = if gold {
                opacity * (0.86 + 0.14 * border)
            } else {
                opacity
            };
            rgba.extend(light.map(|n| n.round() as u8));
            rgba.push((255. * opacity).round() as u8);
        }
    }
    let texture = Texture {
        width: TW,
        height: TH,
        truncated_width: TW,
        truncated_height: TH,
        chunk_index: 0,
        kind: "RGBA8".into(),
        rgba,
        bc3: vec![],
    };
    let icon = Icon {
        width: TW,
        height: TH,
        origin_x: f64::from(TW) / 2.,
        origin_y: f64::from(TH) / 2.,
        ..Icon::default()
    };
    Atlas {
        texture,
        icons: BTreeMap::from([("silk".into(), icon)]),
    }
}

// Sixteen different bicubic surfaces plus the first one to close the loop.
// Interpolation between the keys is performed by the player, not the encoder.
fn key(i: i64, gold: bool) -> V {
    let phase = TAU * (i % KEYS) as f64 / KEYS as f64 + if gold { 1.6 } else { 0.0 };
    let mut net = Vec::with_capacity(32);
    for row in 0..4 {
        for col in 0..4 {
            let v = row as f64 / 3. - 0.5;
            let wave = (phase - col as f64 * 1.55).sin();
            let x = col as f64 / 3.
                + v * (0.088 * wave + 0.033)
                + (phase + row as f64 * 0.57).cos() * 0.025;
            let center = [0.25, -1.68, 1.65, -0.34][col];
            let twist = [0.31, 1.8, 0.82, 0.16][col] + wave * 0.32;
            let center = if gold {
                [0.53, 0.57, -1.23, 0.58][col]
            } else {
                center
            };
            let width = if gold {
                [0.03, 0.67, 0.52, 0.04][col]
            } else {
                twist.max(0.025)
            };
            let y = 0.55 + center + wave * [0.17, 0.57, 0.54, 0.19][col] + v * width;
            net.extend([V::Real(x), V::Real(y)]);
        }
    }
    let mesh = object([("bp", V::Array(net)), ("cc", V::Null)]);
    let content = object([
        (
            "src",
            V::String(if gold { "gilt".into() } else { "fabric".into() }),
        ),
        ("icon", V::String("silk".into())),
        ("bm", V::Int(16)),
        (
            "coord",
            V::Array(vec![V::Int(0), V::Int(0), V::Int(i64::from(gold))]),
        ),
        ("mesh", mesh),
    ]);
    object([
        ("time", V::Int(i)),
        ("type", V::Int(3)),
        ("content", content),
    ])
}

fn ribbon() -> Arc<Model> {
    let layer = |gold: bool| {
        object([
            ("type", V::Int(0)),
            ("coordinate", V::Int(0)),
            (
                "label",
                V::String(if gold { "trim".into() } else { "scarf".into() }),
            ),
            ("meshTransform", V::Int(1)),
            ("meshDivision", V::Int(if gold { 24 } else { 32 })),
            ("parameterize", V::Int(0)),
            (
                "frameList",
                V::Array((0..=KEYS).map(|i| key(i, gold)).collect()),
            ),
            ("children", V::Array(vec![])),
        ])
    };
    let phase = object([
        ("id", V::String("phase".into())),
        ("rangeBegin", V::Int(0)),
        ("rangeEnd", V::Int(KEYS)),
        ("division", V::Int(KEYS)),
    ]);
    let motion = object([
        ("layer", V::Array(vec![layer(false), layer(true)])),
        ("parameter", V::Array(vec![phase])),
    ]);
    Arc::new(Model {
        base_chara: "studio".into(),
        base_motion: "wind".into(),
        object: object([("studio", object([("motion", object([("wind", motion)]))]))]),
        screen: Screen {
            width: W as u32,
            height: H as u32,
            ..Screen::default()
        },
        sources: BTreeMap::from([
            ("fabric".into(), cloth(false)),
            ("gilt".into(), cloth(true)),
        ]),
        ..Model::default()
    })
}
// Overlay the *projected* topology, including the renderer's diagonals.
fn line(pixels: &mut [Color], a: Point, b: Point, opacity: f64, ink: Color) {
    let len = (b.x - a.x).hypot(b.y - a.y);
    let n = (len * 1.5).ceil().max(1.) as usize;
    for j in 0..n {
        let t = j as f64 / n as f64;
        let (x, y) = (a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
        for i in [x.floor() as isize, x.floor() as isize + 1] {
            for k in [y.floor() as isize, y.floor() as isize + 1] {
                if i >= 0 && k >= 0 && i < W as isize && k < H as isize {
                    let px = &mut pixels[k as usize * W + i as usize];
                    let alpha = (1. - (x - i as f64).abs()) * (1. - (y - k as f64).abs());
                    *px = mix(*px, ink, alpha * opacity);
                }
            }
        }
    }
}
fn wireframe(pixels: &mut [Color], mesh: &Mesh, index: usize) {
    let ink = if index == 0 {
        [140., 216., 250.]
    } else {
        [255., 199., 135.]
    };
    let stride = mesh.topology.grid.cols as usize + 1;
    let points = &mesh.positions;
    for (i, &a) in points.iter().enumerate() {
        if i % stride != 0 {
            line(pixels, a, points[i - 1], 0.84, ink);
        }
        if i >= stride {
            line(pixels, a, points[i - stride], 0.85, ink);
            if i % stride != stride - 1 {
                line(pixels, a, points[i - stride + 1], 0.28, ink);
            }
        }
    }
}
fn sky(i: usize) -> Color {
    let x = (i % W) as f64 / 2.;
    let y = (i / W) as f64 / 2.;
    let glow = curve((x - 242.) / 249.) * curve((y - 116.) / 104.);
    let p = mix([11., 19., 39.], [33., 58., 99.], glow);
    let p = mix(
        p,
        [93., 73., 165.],
        curve((x - 350.) / 124.) * curve((y - 170.) / 75.) * 0.39,
    );
    let mark = if (x as usize).is_multiple_of(32) || (y as usize + 2).is_multiple_of(32) {
        0.028
    } else {
        0.
    };
    let hash = ((i / W / 2 * W + i % W / 2) as u32)
        .wrapping_mul(2_654_435_761)
        .rotate_left(15)
        .wrapping_mul(1_711_163);
    let spark = if hash < 2_100_000 {
        0.55 * hash as f64 / 2_100_000.
    } else {
        0.
    };
    mix(p, [201., 215., 248.], mark + spark)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut actor = Actor::new(ribbon())?;
    actor.player_mut().show();
    let sky: Vec<_> = (0..W * H).map(sky).collect();
    let mut pixels = vec![0; W * H * 4];
    let mut rgb = Vec::with_capacity(W * H * 6);
    let mut wire = sky.clone();
    let mut output = io::BufWriter::new(io::stdout().lock());
    for k in 0..FRAMES {
        let phase = (k as f32 * KEYS as f32) / FRAMES as f32;
        actor.player_mut().set_variable("phase", phase, 0., 0.)?;
        actor.progress(60. / 24.)?;
        let frame = actor.frame(W as u32, H as u32)?.ok_or("hidden actor")?;
        render::render(&frame, &mut pixels, W * 4)?;
        wire.copy_from_slice(&sky);
        assert_eq!(frame.meshes.len(), 2);
        for (i, mesh) in frame.meshes.iter().enumerate() {
            wireframe(&mut wire, mesh, i);
        }
        rgb.clear();
        for y in 0..H {
            for side in 0..2 {
                for x in 0..W {
                    let i = x + W * y;
                    let src = &pixels[i * 4..][..4];
                    let c = std::array::from_fn(|j| f64::from(src[j]));
                    let alpha = f64::from(src[3]) / 255.;
                    let mut p = if side == 0 {
                        mix(wire[i], c, alpha * 0.24)
                    } else {
                        mix(sky[i], c, alpha)
                    };
                    if x < 2 && side == 1 {
                        p = mix(
                            p,
                            [178., 215., 255.],
                            0.21 * curve((y as f64 / 2. - 126.) / 88.),
                        );
                    }
                    rgb.extend(p.map(|v| v.round() as u8));
                }
            }
        }
        output.write_all(&rgb)?;
    }
    output.flush()?;
    Ok(())
}
