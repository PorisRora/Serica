// SPDX-License-Identifier: GPL-3.0-or-later
//! Linux-only, offscreen differential probe. See tools/reference/GLES.md.
#[cfg(all(target_os = "linux", feature = "gles"))]
#[path = "../tools/reference/gles_cases.rs"]
mod cases;
#[cfg(all(target_os = "linux", feature = "gles"))]
#[path = "../tools/reference/gles_egl.rs"]
mod egl;
#[cfg(any(test, all(target_os = "linux", feature = "gles")))]
#[path = "../tools/reference/gles_metrics.rs"]
mod metrics;

#[cfg(not(all(target_os = "linux", feature = "gles")))]
fn main() {
    eprintln!("SKIP: gles_diff needs a Linux target and the gles feature");
    std::process::exit(77);
}
#[cfg(all(target_os = "linux", feature = "gles"))]
fn main() -> std::process::ExitCode {
    match app::run() {
        Ok(code) => code.into(),
        Err(error) => {
            eprintln!("ERROR: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
#[cfg(all(target_os = "linux", feature = "gles"))]
mod app {
    use super::{cases, egl::Offscreen, metrics::Errors};
    use serica::{
        gles::{Device, Renderer, Stats},
        motion::AtlasStorage,
        plan::{Frame, Op},
        read_group, render, Actor, Model, Player,
    };
    use std::{
        collections::{BTreeMap, BTreeSet},
        env, fs,
        io::{self, Write},
        path::{Path, PathBuf},
        rc::Rc,
        sync::Arc,
    };

    type Check<T> = Result<T, Box<dyn std::error::Error>>;
    const HELP: &str =
        "gles_diff [--fixtures] [--es auto|2|3] [--bc3] [--strict] [--require-native]
    [--frames N] [--width W] [--height H] [--limit N] [MODEL_OR_DIR ...]
With no paths, run the procedural fixtures. File paths are sorted before applying --limit.";
    struct Options {
        fixtures: bool,
        es: Option<i32>,
        bc3: bool,
        strict: bool,
        require_native: bool,
        frames: usize,
        width: u32,
        height: u32,
        files: Vec<PathBuf>,
    }
    impl Options {
        fn parse() -> Check<Option<Self>> {
            let mut cfg = Self {
                fixtures: false,
                es: None,
                bc3: false,
                strict: false,
                require_native: false,
                frames: 14,
                width: 640,
                height: 480,
                files: vec![],
            };
            let mut items = env::args_os().skip(1);
            let mut limit = usize::MAX;
            let mut options = true;
            while let Some(raw) = items.next() {
                let arg = raw.to_string_lossy();
                if options && arg == "--" {
                    options = false;
                    continue;
                }
                if options && arg.starts_with('-') {
                    let mut value = || -> Check<String> {
                        Ok(items
                            .next()
                            .ok_or("missing option value")?
                            .into_string()
                            .map_err(|_| "invalid option")?)
                    };
                    match arg.as_ref() {
                        "-h" | "--help" => {
                            println!("{HELP}");
                            return Ok(None);
                        }
                        "--fixtures" => cfg.fixtures = true,
                        "--es" => {
                            cfg.es = match value()?.as_str() {
                                "auto" => None,
                                "2" => Some(2),
                                "3" => Some(3),
                                _ => return Err("invalid ES version".into()),
                            }
                        }
                        "--bc3" => cfg.bc3 = true,
                        "--strict" => cfg.strict = true,
                        "--require-native" => cfg.require_native = true,
                        "--frames" => cfg.frames = value()?.parse()?,
                        "--width" => cfg.width = value()?.parse()?,
                        "--height" => cfg.height = value()?.parse()?,
                        "--limit" => limit = value()?.parse()?,
                        _ => return Err(format!("unknown argument {arg}").into()),
                    }
                } else {
                    let path = PathBuf::from(raw);
                    if path.is_symlink() {
                        return Err("symbolic input link".into());
                    }
                    if path.is_dir() {
                        let start = cfg.files.len();
                        for item in fs::read_dir(&path)? {
                            let item = item?;
                            if !item.file_type()?.is_file() {
                                continue;
                            }
                            let key = item.file_name().to_string_lossy().to_lowercase();
                            if key != "dummy.psb"
                                && (key.ends_with(".psb") || key.ends_with(".mdf"))
                            {
                                cfg.files.push(item.path());
                            }
                        }
                        if cfg.files.len() == start {
                            return Err("empty model directory".into());
                        }
                    } else if path.is_file() {
                        cfg.files.push(path);
                    } else {
                        return Err("model path is not a regular file".into());
                    }
                }
            }
            if !(1..=4096).contains(&cfg.width)
                || !(1..=4096).contains(&cfg.height)
                || !(1..=1024).contains(&cfg.frames)
                || limit == 0
            {
                return Err("invalid sampling range".into());
            }
            cfg.files.sort();
            cfg.files.dedup();
            cfg.files.truncate(limit);
            if cfg.files.is_empty() {
                cfg.fixtures = true;
            }
            Ok(Some(cfg))
        }
    }
    fn load(file: &Path, bc3: bool) -> Check<Arc<Model>> {
        if fs::metadata(file)?.len() > 256 << 20 {
            return Err("PSB input budget".into());
        }
        let storage = if bc3 {
            AtlasStorage::RetainBc3
        } else {
            AtlasStorage::Decoded
        };
        Ok(read_group(&[&fs::read(file)?], storage)?)
    }
    #[derive(Clone, Debug, Default)]
    struct Work {
        frames: u64,
        draws: u64,
        triangles: u64,
        positions: u64,
        layout_uploads: u64,
        layout_bytes: u64,
        atlas_uploads: u64,
        backdrop: u64,
        cpu_frames: u64,
        masks: u64,
        rejected: u64,
        meshes: u64,
        vertices: u64,
        plan_masks: u64,
        mask_ops: u64,
        passes: u64,
        bc3_atlases: u64,
        colors: u64,
        coverage: u64,
    }
    impl Work {
        fn from_frame(a: Stats, b: Stats, f: &Frame<'_>) -> Self {
            Self {
                frames: b.frames - a.frames,
                draws: b.draw_calls - a.draw_calls,
                triangles: b.triangles - a.triangles,
                positions: b.position_bytes - a.position_bytes,
                layout_uploads: b.layout_uploads - a.layout_uploads,
                layout_bytes: b.layout_bytes - a.layout_bytes,
                atlas_uploads: b.atlas_uploads - a.atlas_uploads,
                backdrop: b.backdrop_copies - a.backdrop_copies,
                cpu_frames: b.cpu_frames - a.cpu_frames,
                masks: b.masks - a.masks,
                rejected: u64::from(b.shader_rejected),
                meshes: f.meshes.len() as u64,
                vertices: f.meshes.iter().map(|m| m.positions.len() as u64).sum(),
                plan_masks: f.mask_count as u64,
                mask_ops: f.ops.iter().filter(|op| matches!(op, Op::Mask(..))).count() as u64,
                passes: f.meshes.iter().map(|m| m.effects.len() as u64).sum(),
                bc3_atlases: f.atlases.iter().filter(|t| !t.bc3.is_empty()).count() as u64,
                colors: f.ops.iter().filter(|op| matches!(op, Op::Color(_))).count() as u64,
                coverage: f.coverage_work,
            }
        }
        fn sum(&mut self, other: &Self) {
            macro_rules! add { ($($k:ident),*) => { $(self.$k+=other.$k;)* }; }
            add!(
                frames,
                draws,
                triangles,
                positions,
                layout_uploads,
                layout_bytes,
                atlas_uploads,
                backdrop,
                cpu_frames,
                masks,
                rejected,
                meshes,
                vertices,
                plan_masks,
                mask_ops,
                passes,
                bc3_atlases,
                colors,
                coverage
            );
        }
    }
    #[derive(Clone, Debug, Default)]
    struct Row {
        work: Work,
        errors: Errors,
        model: String,
        stage: String,
        index: usize,
        w: u32,
        h: u32,
    }
    impl Row {
        fn add(&mut self, v: &Self) {
            if self.work.frames == 0 || v.errors.maximum > self.errors.maximum {
                self.model.clone_from(&v.model);
                self.stage.clone_from(&v.stage);
                self.index = v.index;
                self.w = v.w;
                self.h = v.h;
            }
            self.errors.merge(&v.errors);
            self.work.sum(&v.work);
        }
        fn fields(&self, scope: &str, route: &str, group: &str) -> Vec<(&'static str, String)> {
            let (q, d) = (&self.work, &self.errors);
            let (x, y, c) = if d.maximum == 0 {
                (-1, -1, "-")
            } else {
                (
                    (d.peak_pixel % self.w as usize) as i32,
                    (d.peak_pixel / self.w as usize) as i32,
                    ["R", "G", "B", "A"][d.peak_channel],
                )
            };
            macro_rules! columns {
                ($($k:literal => $v:expr),* $(,)?) => {vec![$(($k,($v).to_string())),*]};
            }
            columns! {
                "scope"=>scope,"route"=>route,"group"=>group,"model"=>&self.model,
                "frame"=>self.index,"stage"=>&self.stage,"width"=>self.w,"height"=>self.h,
                "frames"=>q.frames,"pixels"=>d.pixels,"changed_pixels"=>d.changed,"gt1"=>d.gt1,"gt4"=>d.gt4,
                "max_abs"=>d.maximum,"peak_x"=>x,"peak_y"=>y,"peak_channel"=>c,"mae"=>d.mae(),
                "peak_cpu_alpha"=>d.peak_alpha[0],"peak_gles_alpha"=>d.peak_alpha[1],"visible_max"=>d.visible_max,
                "alpha_max"=>d.alpha_max,"alpha_mae"=>d.alpha_mae(),"premult_rgb_mae"=>d.premult_rgb_mae(),
                "cpu_non_clear"=>d.non_clear[0],"gles_non_clear"=>d.non_clear[1],
                "cpu_visible"=>d.visible[0],"gles_visible"=>d.visible[1],"coverage_iou"=>d.coverage_iou(),
                "cpu_partial"=>d.partial[0],"gles_partial"=>d.partial[1],"lost_coverage"=>d.lost,"gained_coverage"=>d.gained,
                "edge_pixels"=>d.edges,"edge_changed"=>d.edge_changed,"edge_max"=>d.edge_max,"edge_mae"=>d.edge_mae(),
                "hidden_rgb_changed"=>d.hidden_rgb,"meshes"=>q.meshes,"vertices"=>q.vertices,"color_ops"=>q.colors,
                "plan_masks"=>q.plan_masks,"mask_ops"=>q.mask_ops,"spatial_passes"=>q.passes,"coverage_work"=>q.coverage,
                "draw_calls"=>q.draws,"triangles"=>q.triangles,"position_bytes"=>q.positions,
                "layout_uploads"=>q.layout_uploads,"layout_bytes"=>q.layout_bytes,"atlas_uploads"=>q.atlas_uploads,
                "bc3_atlases"=>q.bc3_atlases,"backdrop_copies"=>q.backdrop,"gpu_masks"=>q.masks,
                "cpu_frames"=>q.cpu_frames,"shader_rejected_frames"=>q.rejected,
            }
        }
    }
    #[derive(Default)]
    struct Summary {
        groups: BTreeMap<(&'static str, &'static str, String), Row>,
        header: bool,
        measured: usize,
        mesh_frames: usize,
        fallback_frames: usize,
        changed: usize,
        failed: usize,
    }
    impl Summary {
        fn write(&mut self, v: &Row, scope: &str, route: &str, group: &str) -> Check<()> {
            let fields = v.fields(scope, route, group);
            let mut out = io::stdout().lock();
            if !self.header {
                let labels = fields.iter().map(|(label, _)| *label).collect::<Vec<_>>();
                writeln!(out, "{}", labels.join("\t"))?;
                self.header = true;
            }
            let values = fields.into_iter().map(|(_, v)| v).collect::<Vec<_>>();
            writeln!(out, "{}", values.join("\t"))?;
            Ok(())
        }
        fn record(&mut self, v: Row, f: &Frame<'_>) -> Check<()> {
            let route = if v.work.cpu_frames > 0 {
                "cpu_upload"
            } else {
                "gles"
            };
            let modes: BTreeSet<_> = f
                .ops
                .iter()
                .filter_map(|op| match *op {
                    Op::Color(i) => Some(f.meshes[i].material.mode),
                    _ => None,
                })
                .collect();
            let mut labels: Vec<String> = modes.iter().map(|m| format!("mode_{m}")).collect();
            if v.work.plan_masks != 0 {
                labels.push("mask".into());
            }
            if f.meshes.iter().any(|m| m.material.corners.is_some()) {
                labels.push("gradient".into());
            }
            if f.meshes.iter().any(|m| m.positions.len() > 4) {
                labels.push("subdivided".into());
            }
            if v.work.passes > 0 {
                labels.push("spatial".into());
            }
            if v.work.bc3_atlases > 0 {
                labels.push("retained_bc3".into());
            }
            if labels.is_empty() {
                labels.push("clear".into());
            }
            let sig = labels.join("+");
            self.write(&v, "sample", route, &sig)?;
            self.groups
                .entry(("route", route, "all".into()))
                .or_default()
                .add(&v);
            self.groups
                .entry(("signature", route, sig))
                .or_default()
                .add(&v);
            for label in labels {
                self.groups
                    .entry(("contains", route, label))
                    .or_default()
                    .add(&v);
            }
            self.groups
                .entry(("phase", route, v.stage.clone()))
                .or_default()
                .add(&v);
            self.measured += 1;
            self.fallback_frames += usize::from(v.work.cpu_frames > 0);
            self.mesh_frames += usize::from(v.work.cpu_frames == 0 && v.work.draws > 0);
            self.changed += usize::from(v.errors.changed > 0);
            Ok(())
        }
        fn finish(&mut self, cfg: &Options) -> Check<u8> {
            for ((scope, route, group), row) in std::mem::take(&mut self.groups) {
                self.write(&row, scope, route, &group)?;
            }
            io::stdout().flush()?;
            eprintln!("measured={} native_draw_frames={} cpu_upload_frames={} differing_frames={} failed_models={}",
                self.measured,self.mesh_frames,self.fallback_frames,self.changed,self.failed);
            if self.failed > 0 {
                return Ok(1);
            }
            if self.mesh_frames == 0 {
                eprintln!("SKIP: no native GLES draws, all frames were clear or CPU uploads");
                return Ok(77);
            }
            if (cfg.strict && self.changed != 0)
                || (cfg.require_native && self.fallback_frames != 0)
            {
                return Ok(2);
            }
            Ok(0)
        }
    }
    fn probe(
        display: &Offscreen,
        device: &Rc<Device>,
        summary: &mut Summary,
        cfg: &Options,
        name: &str,
        model: Arc<Model>,
        synthetic: bool,
    ) -> Check<()> {
        let mut actor = Actor::from_player(Player::with_seed(model, 1700000000)?);
        let mut renderer = Renderer::new(device.clone())?;
        if summary.measured == 0 || renderer.stats().shader_rejected {
            eprintln!(
                "mesh fetch ESSL={} rejected={}",
                renderer.stats().fetch_version,
                renderer.stats().shader_rejected
            );
        }
        let (mut cpu, mut gpu) = (Vec::new(), Vec::new());
        let n = if synthetic { 4 } else { cfg.frames };
        for index in 0..n {
            let stage = if synthetic {
                cases::synthetic_step(actor.player_mut(), index)?
            } else {
                cases::archive_step(actor.player_mut(), index)?
            };
            let (w, h) = if synthetic {
                (cases::WIDTH, cases::HEIGHT)
            } else if index >= 10 {
                (cfg.width.min(384), cfg.height.min(304))
            } else {
                (cfg.width, cfg.height)
            };
            // Exactly one compiled frame, including its tessellation, masks and
            // effect ordering, is consumed by both paths during this iteration.
            let f = actor.frame(w, h)?.ok_or("unexpected hidden frame")?;
            cpu.resize(w as usize * h as usize * 4, 0);
            render::render(&f, &mut cpu, w as usize * 4)?;
            let prior = renderer.stats();
            let texture = renderer.render(&f)?;
            let work = Work::from_frame(prior, renderer.stats(), &f);
            if work.frames != 1 || work.cpu_frames > 1 {
                return Err("inconsistent renderer counters".into());
            }
            display.readback(texture, w, h, &mut gpu)?;
            let errors = Errors::measure(&cpu, &gpu, f.clear);
            let row = Row {
                work,
                errors,
                model: name.into(),
                stage: stage.into(),
                index,
                w,
                h,
            };
            summary.record(row, &f)?;
        }
        Ok(())
    }
    pub fn run() -> Check<u8> {
        let Some(cfg) = Options::parse()? else {
            return Ok(0);
        };
        let display = match Offscreen::open(cfg.es) {
            Ok(d) => d,
            Err(error) => {
                eprintln!("SKIP: {error}");
                return Ok(77);
            }
        };
        eprintln!("{}", display.info());
        // SAFETY: The EGL guard stays alive through all Device/Renderer drops.
        // All calls are synchronous on this thread with that same context.
        let device = match unsafe { Device::attach() } {
            Ok(d) => d,
            Err(error) => {
                eprintln!("SKIP: GLES attachment failed ({error})");
                return Ok(77);
            }
        };
        let mut summary = Summary::default();
        if cfg.fixtures {
            for case in cases::variants() {
                let name = case.name();
                if let Err(e) = probe(
                    &display,
                    &device,
                    &mut summary,
                    &cfg,
                    &name,
                    cases::model(case),
                    true,
                ) {
                    eprintln!("ERROR: {name} ({e})");
                    summary.failed += 1;
                }
            }
        }
        for file in &cfg.files {
            let name = file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .replace(['\t', '\r', '\n'], "_");
            if let Err(e) = load(file, cfg.bc3)
                .and_then(|m| probe(&display, &device, &mut summary, &cfg, &name, m, false))
            {
                eprintln!("ERROR: {name} ({e})");
                summary.failed += 1;
            }
        }
        summary.finish(&cfg)
    }
}
