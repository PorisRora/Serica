// SPDX-License-Identifier: GPL-3.0-or-later
//! Desktop-only differential probe. See tools/reference/README.md.
#[path = "../tools/reference/metrics.rs"]
mod metrics;
use metrics::{Delta, Report};
use serica::{
    motion::{decode_state, AtlasStorage},
    plan::{self, Filter, Frame, Op},
    player::{read_group, Actor},
    render, Player, Value as V,
};
use std::{
    env, fs,
    io::{self, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

type Check<T> = Result<T, Box<dyn std::error::Error>>;

struct Oracle {
    proc: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl Oracle {
    fn new(tool: &Path, model: &Path) -> Check<Self> {
        let mut proc = Command::new(tool)
            .arg(model)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = proc.stdin.take().ok_or("no oracle stdin")?;
        let output = BufReader::new(proc.stdout.take().ok_or("no oracle stdout")?);
        Ok(Self {
            proc,
            input,
            output,
        })
    }
    fn cmd(&mut self, line: &str) -> Check<()> {
        writeln!(self.input, "{line}")?;
        Ok(())
    }
    fn frame(&mut self, w: u32, h: u32, pixels: bool) -> Check<()> {
        self.cmd(&format!("frame {w} {h} {}", u8::from(pixels)))?;
        self.input.flush()?;
        let mut magic = [0; 4];
        self.output.read_exact(&mut magic)?;
        if magic != *b"SDC1" {
            return Err("comparison frame protocol".into());
        }
        Ok(())
    }
    fn section(&mut self, alignment: usize) -> Check<Vec<u8>> {
        let mut n = [0u8; 4];
        self.output.read_exact(&mut n)?;
        let size = u32::from_le_bytes(n) as usize;
        if size > 128 << 20 || !size.is_multiple_of(alignment) {
            return Err("invalid comparison section".into());
        }
        let mut bytes = vec![0; size];
        self.output.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    fn restore(&mut self, wire: &[u8]) -> Check<()> {
        self.cmd(&format!("peer {}", wire.len()))?;
        self.input.write_all(wire)?;
        self.input.flush()?;
        Ok(())
    }
    fn finish(&mut self) -> Check<()> {
        self.cmd("quit")?;
        self.input.flush()?;
        if self.output.read(&mut [0u8; 1])? != 0 {
            return Err("unconsumed oracle output".into());
        }
        if !self.proc.wait()?.success() {
            return Err("oracle failed".into());
        }
        Ok(())
    }
}
impl Drop for Oracle {
    fn drop(&mut self) {
        if self.proc.try_wait().ok().flatten().is_none() {
            let _ = self.proc.kill();
            let _ = self.proc.wait();
        }
    }
}
fn nums(values: impl IntoIterator<Item = f64>) -> V {
    V::Array(values.into_iter().map(V::Real).collect())
}
fn boolean(v: bool) -> f64 {
    u8::from(v) as f64
}
fn observe(p: &Player) -> Check<V> {
    let pose = p.pose();
    let m = p.metadata();
    let status = nums([
        boolean(p.is_animating()),
        boolean(p.is_modified()),
        boolean(p.is_hidden()),
        boolean(p.get_blink_enabled()),
        p.get_color() as f64,
        boolean(p.get_queuing()),
        m.variables.len() as f64,
        m.main.len() as f64,
        m.diff.len() as f64,
    ]);
    let playing = V::Array(
        (0..p.count_playing_timelines())
            .map(|i| {
                let name = p.playing_timeline_label_at(i);
                V::Array(vec![
                    V::String(name.clone()),
                    V::Real(p.playing_timeline_flags_at(i) as f64),
                    V::Real(p.get_timeline_blend_ratio(&name) as f64),
                    V::Real(boolean(p.is_loop_timeline(&name))),
                    V::Real(p.get_timeline_total_frame_count(&name) as f64),
                ])
            })
            .collect(),
    );
    let transform = nums(
        [
            pose.x,
            pose.y,
            pose.scale,
            pose.mesh_ratio,
            pose.rot,
            pose.grayscale,
            pose.color[0],
            pose.color[1],
            pose.color[2],
            pose.color[3],
            u8::from(pose.smoothing) as f32,
            p.get_outer_rot(),
        ]
        .map(f64::from),
    );
    let actual = V::Object(
        pose.variables
            .iter()
            .map(|(k, v)| (k.clone(), V::Real(*v as f64)))
            .collect(),
    );
    let logical = V::Object(
        pose.variables
            .keys()
            .map(|k| (k.clone(), V::Real(p.get_variable(k) as f64)))
            .collect(),
    );
    let points = V::Object(
        plan::cached_points(p.model(), pose, p.frame_cache())?
            .into_iter()
            .map(|(k, v)| (k, nums(v.map(f64::from))))
            .collect(),
    );
    Ok(V::Object(
        [
            ("status", status),
            ("playing", playing),
            ("transform", transform),
            ("pose", actual),
            ("logical", logical),
            ("points", points),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect(),
    ))
}
fn legacy_doubles(bytes: &[u8]) -> impl Iterator<Item = f64> + '_ {
    bytes
        .as_chunks::<8>()
        .0
        .iter()
        .copied()
        .map(f64::from_le_bytes)
}
fn doubles(
    probe: &mut Oracle,
    out: &mut Report,
    key: &'static str,
    actual: impl IntoIterator<Item = f64>,
) -> Check<()> {
    out.entry(key)
        .or_default()
        .stream(legacy_doubles(&probe.section(8)?), actual);
    Ok(())
}
fn compare_plan(probe: &mut Oracle, f: &Frame<'_>, out: &mut Report) -> Check<()> {
    let mut topology = vec![
        f.width,
        f.height,
        f.mask_count as u32,
        u32::from(f.smooth),
        f.clear[0] as u32,
        f.clear[1] as u32,
        f.clear[2] as u32,
        f.clear[3] as u32,
        f.atlases.len() as u32,
        f.meshes.len() as u32,
        f.ops.len() as u32,
    ];
    for a in &f.atlases {
        topology.extend([a.chunk_index, a.width, a.height]);
    }
    for &op in f.ops {
        topology.extend(match op {
            Op::BeginMask(id) => [0, id as u32, 0],
            Op::Mask(id, i) => [1, id as u32, i as u32],
            Op::EndMask(id) => [2, id as u32, 0],
            Op::Color(i) => [3, 0, i as u32],
        });
    }
    let mut materials = Vec::new();
    let mut colors = Vec::new();
    let mut passes = Vec::new();
    for m in f.meshes {
        let grid = m.topology.grid;
        let (cols, rows) = (u32::from(grid.cols), u32::from(grid.rows));
        let n = m.positions.len() as u32;
        topology.push(m.atlas as u32);
        topology.extend(m.tile);
        topology.extend([
            cols,
            rows,
            m.material.mode,
            n,
            m.masks.len() as u32,
            if m.material.corners.is_some() { n } else { 0 },
            m.effects.len() as u32,
        ]);
        topology.extend(m.masks.iter().map(|&n| n as u32));
        materials.extend(m.material.gain);
        materials.extend([m.material.gray, m.material.opacity]);
        if m.material.corners.is_some() {
            for y in 0..=rows {
                for x in 0..=cols {
                    colors.extend(
                        m.material
                            .color(x, y, cols, rows)
                            .ok_or("missing corner color")?,
                    );
                }
            }
        }
        for pass in &m.effects {
            let (corner, index, vertical, cell, phase) = match pass.filter {
                Filter::Mosaic {
                    cell,
                    phase,
                    corner,
                } => (corner, 0, false, cell, phase),
                Filter::Blur { index, vertical } => (None, index as u32, vertical, 0., [0.; 2]),
            };
            let flags = corner.unwrap_or([false; 2]);
            topology.extend(pass.rect);
            topology.extend([
                u32::from(corner.is_some()),
                u32::from(flags[0]),
                u32::from(flags[1]),
                index,
                u32::from(vertical),
            ]);
            passes.extend([cell as f64, phase[0] as f64, phase[1] as f64]);
        }
    }
    let words = probe.section(4)?;
    out.entry("topology").or_default().stream(
        words
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes),
        topology,
    );
    doubles(probe, out, "material", materials)?;
    doubles(
        probe,
        out,
        "xy",
        f.meshes
            .iter()
            .flat_map(|m| m.positions.iter().flat_map(|p| [p.x, p.y])),
    )?;
    doubles(
        probe,
        out,
        "uv",
        f.meshes
            .iter()
            .flat_map(|m| m.topology.uv.iter().flat_map(|p| [p.x, p.y])),
    )?;
    out.entry("vertex_colors")
        .or_default()
        .stream(probe.section(1)?, colors);
    doubles(probe, out, "filters", passes)?;
    let work = u64::from_le_bytes(
        probe
            .section(8)?
            .try_into()
            .map_err(|_| "coverage length")?,
    );
    out.entry("coverage")
        .or_default()
        .sample(work as f64, f.coverage_work as f64);
    Ok(())
}
fn compare_pixels(probe: &mut Oracle, f: &Frame<'_>, out: &mut Report, pixels: bool) -> Check<()> {
    let expected = probe.section(4)?;
    if !pixels {
        if !expected.is_empty() {
            return Err("unexpected oracle pixel payload".into());
        }
        return Ok(());
    }
    let row = f.width as usize * 4;
    let stride = row + 28;
    if expected.len() != row * f.height as usize {
        return Err("oracle RGBA length".into());
    }
    let mut rgba = vec![0xabu8; stride * f.height as usize];
    render::render(f, &mut rgba, stride)?;
    for y in 0..f.height as usize {
        let at = y * stride;
        if rgba[at + row..at + stride].iter().any(|&c| c != 0xab) {
            return Err("Rust RGBA row padding".into());
        }
        rgba.copy_within(at..at + row, y * row);
    }
    metrics::pixels(out, &expected, &rgba[..row * f.height as usize], f.clear);
    Ok(())
}
fn sample(
    probe: &mut Oracle,
    actor: &mut Actor,
    w: u32,
    h: u32,
    pixels: bool,
) -> Check<(Report, Vec<u8>)> {
    probe.frame(w, h, pixels)?;
    let wire = probe.section(1)?;
    let rust = actor.player().capture()?;
    let mut report = Report::new();
    report.entry("state_wire").or_default().equal(wire == rust);
    let reference = decode_state(&wire)?;
    let candidate = decode_state(&rust)?;
    report
        .entry("state_values")
        .or_default()
        .values(&reference, &candidate);
    let old = decode_state(&probe.section(1)?)?;
    let new = observe(actor.player())?;
    for name in [
        "status",
        "playing",
        "transform",
        "pose",
        "logical",
        "points",
    ] {
        report
            .entry(name)
            .or_default()
            .values(old.required(name)?, new.required(name)?);
    }
    let frame = actor.frame(w, h)?.ok_or("unexpected hidden frame")?;
    compare_plan(probe, &frame, &mut report)?;
    compare_pixels(probe, &frame, &mut report, pixels)?;
    Ok((report, wire))
}
fn quoted(s: &str) -> Check<String> {
    if s.contains(['\r', '\n', '\0']) || s.len() > 4096 {
        return Err("invalid comparison label".into());
    }
    Ok(format!(
        "\"{}\"",
        s.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}
fn emit(frame: usize, stage: &str, width: u32, height: u32, report: &Report) -> Check<()> {
    let mut stdout = io::stdout().lock();
    for (key, d) in report {
        writeln!(
            stdout,
            "{frame}\t{stage}\t{width}\t{height}\t{key}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            d.count(),
            d.changed,
            d.missing,
            d.maximum,
            d.location.map_or(-1, |n| n as i64),
            d.legacy,
            d.rust
        )?;
    }
    stdout.flush()?;
    Ok(())
}

fn seed() -> u32 {
    let t = 123456789u32 ^ (123456789u32 << 11);
    let now = 1700000000u32;
    now ^ (now >> 19) ^ t ^ (t >> 8)
}
fn compare(
    tool: &Path,
    path: &Path,
    frames: usize,
    mode: &str,
    width: u32,
    height: u32,
) -> Check<bool> {
    if !(1..=21).contains(&frames)
        || !matches!(mode, "all" | "key" | "none")
        || !(1..=4096).contains(&width)
        || !(1..=4096).contains(&height)
    {
        return Err("invalid differential probe arguments".into());
    }
    if fs::metadata(path)?.len() > 256 << 20 {
        return Err("model exceeds input budget".into());
    }
    let model = read_group(&[&fs::read(path)?], AtlasStorage::Decoded)?;
    let idle = model
        .timelines
        .iter()
        .find(|t| t.label == "待機")
        .or_else(|| model.timelines.iter().find(|t| t.loops()))
        .map(|t| t.label.clone());
    let once = model
        .timelines
        .iter()
        .find(|t| !t.loops() && !t.variables.is_empty())
        .map(|t| t.label.clone());
    let mut actor = Actor::from_player(Player::with_seed(model, seed())?);
    let mut probe = Oracle::new(tool, path)?;
    let mut checkpoint = Vec::new();
    let mut last_legacy = Vec::new();
    let mut different = false;
    {
        let p = actor.player_mut();
        probe.cmd("show")?;
        p.show();
        probe.cmd("blink 0")?;
        p.set_blink_enabled(false);
        probe.cmd("scale 0.52 0 0")?;
        p.set_scale(0.52, 0., 0.)?;
        probe.cmd("coord -75 230 0 0")?;
        p.set_coord(-75., 230., 0., 0.)?;
        probe.cmd("tick 0")?;
        p.progress(0.)?;
        if let Some(name) = &idle {
            probe.cmd(&format!("play {} 3", quoted(name)?))?;
            p.play_timeline(name, 3)?;
        }
    }
    let (mut w, mut h) = (width, height);
    for i in 0..frames {
        let p = actor.player_mut();
        let mut dt = Some(0.5f32);
        let stage = match i {
            0 => {
                if idle.is_some() {
                    "idle"
                } else {
                    "base"
                }
            }
            1 => {
                probe.cmd("var face_mouth 20 0 0")?;
                p.set_variable("face_mouth", 20., 0., 0.)?;
                "mouth"
            }
            2 => {
                probe.cmd("var face_talk 5 5 0")?;
                p.set_variable("face_talk", 5., 5., 0.)?;
                "talk"
            }
            3 => {
                probe.cmd("var head_LR -7 3 0")?;
                p.set_variable("head_LR", -7., 3., 0.)?;
                "turn"
            }
            4 => {
                probe.cmd("step")?;
                p.step()?;
                "step"
            }
            5 => "checkpoint",
            6 => {
                probe.cmd("skip")?;
                p.skip()?;
                "skip"
            }
            7 => {
                dt = Some(0.);
                "zero"
            }
            8 => {
                probe.cmd("pass")?;
                p.pass()?;
                "pass"
            }
            9 => {
                let save = p.capture()?;
                if p.restore(&save[..save.len() - 1]).is_ok() || p.capture()? != save {
                    return Err("Rust restore rollback".into());
                }
                probe.cmd("reject")?;
                "invalid_restore"
            }
            10 => {
                w = width.min(384);
                h = height.min(304);
                "resize"
            }
            11 => {
                probe.cmd("var face_talk 0 2 0")?;
                p.set_variable("face_talk", 0., 2., 0.)?;
                "close_mouth"
            }
            12 => {
                probe.cmd("coord 21.25 86.5 0 0")?;
                p.set_coord(21.25, 86.5, 0., 0.)?;
                "move"
            }
            13 => {
                probe.cmd("rot 0.018 0 0")?;
                p.set_rot(0.018, 0., 0.)?;
                probe.cmd("gray 0.37 0 0")?;
                p.set_grayscale(0.37, 0., 0.)?;
                let color = u32::from_be_bytes([98, 113, 128, 212]);
                probe.cmd(&format!("color {color} 0 0"))?;
                p.set_color(color, 0., 0.)?;
                "tint_rotate"
            }
            14 => {
                if let Some(name) = &once {
                    probe.cmd(&format!("play {} 1", quoted(name)?))?;
                    p.play_timeline(name, 1)?;
                    "one_shot"
                } else {
                    "no_one_shot"
                }
            }
            15 => {
                probe.cmd("pass")?;
                p.pass()?;
                "pass_remaining"
            }
            16 => {
                probe.cmd("load")?;
                p.restore(&checkpoint)?;
                if p.capture()? != checkpoint {
                    return Err("Rust save round trip".into());
                }
                (w, h) = (width, height);
                dt = None;
                "local_restore"
            }
            17 => {
                // Use both streams from the same preceding frame. No images,
                // save payloads or model bytes are written to the report.
                let own = p.capture()?;
                probe.restore(&own)?;
                p.restore(&last_legacy)?;
                dt = None;
                "cross_restore"
            }
            18 => {
                dt = Some(1.25);
                "resume"
            }
            19 => {
                if let Some(name) = &idle {
                    probe.cmd(&format!("fade {} 3 0", quoted(name)?))?;
                    p.fade_out_timeline(name, 3., 0.)?;
                    "fade"
                } else {
                    "no_fade"
                }
            }
            20 => {
                probe.cmd("step")?;
                p.step()?;
                "finish"
            }
            _ => unreachable!(),
        };
        if let Some(dt) = dt {
            probe.cmd(&format!("tick {dt}"))?;
            actor.progress(dt)?;
        }
        if i == 5 {
            checkpoint = actor.player().capture()?;
            probe.cmd("save")?;
        }
        let pixels =
            mode == "all" || (mode == "key" && matches!(i, 0 | 3 | 5 | 8 | 13 | 16 | 17 | 18 | 20));
        let (report, wire) = sample(&mut probe, &mut actor, w, h, pixels)?;
        different |= report.values().any(Delta::different);
        emit(i, stage, w, h, &report)?;
        last_legacy = wire;
    }
    probe.finish()?;
    Ok(different)
}
fn main() -> Check<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 6 {
        return Err("usage: serica_diff ORACLE MODEL FRAMES all|key|none WIDTH HEIGHT".into());
    }
    let mismatched = compare(
        Path::new(&args[0]),
        Path::new(&args[1]),
        args[2].to_string_lossy().parse()?,
        &args[3].to_string_lossy(),
        args[4].to_string_lossy().parse()?,
        args[5].to_string_lossy().parse()?,
    )?;
    if mismatched {
        std::process::exit(2);
    }
    Ok(())
}
