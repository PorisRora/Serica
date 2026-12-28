// SPDX-License-Identifier: GPL-3.0-or-later
//! Owned drawing state inside the host's current GLES context. Actors render to
//! textures. Only the driver conformance probe reads synthetic pixels. Only vertex positions stream on
//! warm frames. The layout key compares the full topology without hashing.
use crate::{
    mesh::Grid,
    motion::Texture,
    plan::{Frame, Op},
    Error, Model, Result,
};
use glow::{
    self as gl, HasContext, NativeBuffer as Buffer, NativeFramebuffer as Fbo,
    NativeProgram as Program, NativeTexture as Tex, NativeUniformLocation as Loc,
};
use libloading::Library;
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::{c_void, CStr},
    rc::Rc,
    sync::{Arc, Weak},
    thread::{self, ThreadId},
};

// This context is private to this renderer. Resolve only the GLES calls
// used here and by glow during context discovery. Desktop-only lookups
// otherwise run on the first draw. Update this set when adding GL calls.
mod current;
pub(crate) use current::render_current;

fn renderer_symbol(name: &std::ffi::CStr) -> bool {
    matches!(
        name.to_bytes(),
        b"glActiveTexture"
            | b"glAttachShader"
            | b"glBindAttribLocation"
            | b"glBindBuffer"
            | b"glBindFramebuffer"
            | b"glBindSampler"
            | b"glBindTexture"
            | b"glBindVertexArray"
            | b"glBindVertexArrayAPPLE"
            | b"glBindVertexArrayOES"
            | b"glBufferData"
            | b"glCheckFramebufferStatus"
            | b"glClear"
            | b"glClearColor"
            | b"glColorMask"
            | b"glCompileShader"
            | b"glCompressedTexImage2D"
            | b"glCopyTexSubImage2D"
            | b"glCreateProgram"
            | b"glCreateShader"
            | b"glDeleteBuffers"
            | b"glDeleteFramebuffers"
            | b"glDeleteProgram"
            | b"glDeleteShader"
            | b"glDeleteTextures"
            | b"glDisable"
            | b"glDisableVertexAttribArray"
            | b"glDrawArrays"
            | b"glDrawElements"
            | b"glEnable"
            | b"glIsEnabled"
            | b"glGetFloatv"
            | b"glGetBooleanv"
            | b"glGetVertexAttribfv"
            | b"glReadBuffer"
            | b"glGenVertexArrays"
            | b"glDeleteVertexArrays"
            | b"glEnableVertexAttribArray"
            | b"glFramebufferTexture2D"
            | b"glGenBuffers"
            | b"glGenFramebuffers"
            | b"glGenTextures"
            | b"glGetError"
            | b"glGetIntegerv"
            | b"glGetProgramInfoLog"
            | b"glGetProgramiv"
            | b"glGetShaderInfoLog"
            | b"glGetShaderiv"
            | b"glGetString"
            | b"glGetStringi"
            | b"glGetUniformLocation"
            | b"glLinkProgram"
            | b"glPixelStorei"
            | b"glReadPixels"
            | b"glShaderSource"
            | b"glTexImage2D"
            | b"glTexParameteri"
            | b"glTexSubImage2D"
            | b"glUniform1f"
            | b"glUniform1i"
            | b"glUniform2f"
            | b"glUniform4f"
            | b"glUniform4fv"
            | b"glUseProgram"
            | b"glVertexAttrib2f"
            | b"glVertexAttrib4f"
            | b"glVertexAttribPointer"
            | b"glViewport"
    )
}

type Current = unsafe extern "C" fn() -> *mut c_void;
type Proc = unsafe extern "C" fn(*const i8) -> *const c_void;
fn gpu<T>(v: std::result::Result<T, String>) -> Result<T> {
    v.map_err(|_| Error::Unsupported("GLES object creation"))
}
const CONTEXT_LOST: &str = "GLES context lost (0x0507)";

fn gl_status(code: u32, site: &'static str) -> Result<()> {
    match code {
        gl::NO_ERROR => Ok(()),
        0x0507 => Err(Error::Invalid(CONTEXT_LOST)),
        _ => Err(Error::Invalid(site)),
    }
}

fn check(g: &gl::Context, site: &'static str) -> Result<()> {
    gl_status(unsafe { g.get_error() }, site)
}

/// FRAMEBUFFER selects both bindings on ES3. The caller may have been
/// reading an entirely different FBO, including the default target.
struct Framebuffers<'a> {
    gl: &'a gl::Context,
    draw: Option<Fbo>,
    read: Option<Option<Fbo>>,
    viewport: [i32; 4],
}
impl<'a> Framebuffers<'a> {
    unsafe fn capture(g: &'a gl::Context) -> Self {
        let draw = g.get_parameter_framebuffer(gl::FRAMEBUFFER_BINDING);
        let read = (g.version().major >= 3)
            .then(|| g.get_parameter_framebuffer(gl::READ_FRAMEBUFFER_BINDING));
        let mut viewport = [0; 4];
        g.get_parameter_i32_slice(gl::VIEWPORT, &mut viewport);
        Self {
            gl: g,
            draw,
            read,
            viewport,
        }
    }
}
impl Drop for Framebuffers<'_> {
    fn drop(&mut self) {
        let [x, y, w, h] = self.viewport;
        unsafe {
            self.gl.bind_framebuffer(gl::FRAMEBUFFER, self.draw);
            if let Some(read) = self.read.filter(|v| *v != self.draw) {
                self.gl.bind_framebuffer(gl::READ_FRAMEBUFFER, read);
            }
            self.gl.viewport(x, y, w, h);
        }
    }
}

pub struct Device {
    gl: gl::Context,
    current: Current,
    owner: ThreadId,
    raw: usize,
    // Weak entries are scoped to this EGL owner. The last renderer drops
    // the texture/program; the index cannot keep either the model or GL alive.
    sheets: RefCell<HashMap<usize, std::rc::Weak<Atlas>>>,
    pipeline: RefCell<std::rc::Weak<Pipeline>>,
    _libraries: [Library; 2],
    _local: std::marker::PhantomData<Rc<()>>,
}
impl Device {
    /// # Safety
    /// The caller owns a live GLES context on this thread. All renderer calls
    /// must occur with it current. The host owns the binding state between calls.
    pub unsafe fn attach() -> Result<Rc<Self>> {
        #[cfg(target_os = "android")]
        let names = ["libEGL.so", "libGLESv2.so"];
        #[cfg(not(target_os = "android"))]
        let names = ["libEGL.so.1", "libGLESv2.so.2"];
        let egl = Library::new(names[0]).map_err(|_| Error::Unsupported("missing EGL"))?;
        let lib = Library::new(names[1]).map_err(|_| Error::Unsupported("missing GLES"))?;
        let cur = *egl
            .get::<Current>(b"eglGetCurrentContext\0")
            .map_err(|_| Error::Unsupported("EGL current context"))?;
        let raw = cur() as usize;
        if raw == 0 {
            return Err(Error::Invalid("no current EGL context"));
        }
        let proc = *egl
            .get::<Proc>(b"eglGetProcAddress\0")
            .map_err(|_| Error::Unsupported("EGL proc address"))?;
        let gl = gl::Context::from_loader_function_cstr(|s: &CStr| {
            if !renderer_symbol(s) {
                return std::ptr::null();
            }
            lib.get::<*const c_void>(s.to_bytes_with_nul())
                .map(|p| *p)
                .unwrap_or_else(|_| proc(s.as_ptr().cast()))
        });
        Ok(Rc::new(Self {
            gl,
            raw,
            owner: thread::current().id(),
            current: cur,
            sheets: Default::default(),
            pipeline: Default::default(),
            _libraries: [egl, lib],
            _local: Default::default(),
        }))
    }
    pub fn is_current(&self) -> bool {
        self.owner == thread::current().id() && unsafe { (self.current)() as usize } == self.raw
    }
}
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub frames: u64,
    pub draw_calls: u64,
    pub triangles: u64,
    pub position_bytes: u64,
    pub layout_uploads: u64,
    pub layout_bytes: u64,
    pub atlas_uploads: u64,
    pub atlas_shares: u64,
    pub program_shares: u64,
    pub fetch_compile_failed: bool,
    pub fetch_probe_failed: bool,
    pub backdrop_copies: u64,
    pub cpu_frames: u64,
    pub masks: u64,
    pub shader_rejected: bool,
    /// The device sees earlier draws, but cannot combine overlapping primitives.
    pub fetch_disjoint_only: bool,
    /// ESSL version of the pixel-verified mesh program, or zero.
    pub fetch_version: u16,
}
#[derive(Debug, Clone, PartialEq)]
struct Fixed {
    tile: [u32; 4],
    grid: Grid,
}
#[derive(Default)]
struct Layout {
    keys: Vec<Fixed>,
    order: Vec<Op>,
    starts: Vec<i32>,
    vertices: Vec<usize>,
    elements: Option<Buffer>,
    attrs: Option<Buffer>,
}
impl Layout {
    fn matches(&self, p: &Frame<'_>) -> bool {
        self.elements.is_some()
            && self.attrs.is_some()
            && self.order == p.ops
            && self.keys.len() == p.meshes.len()
            && self
                .keys
                .iter()
                .zip(p.meshes)
                .all(|(a, b)| a.grid == b.topology.grid && a.tile == b.tile)
    }
    unsafe fn purge(&mut self, g: &gl::Context) {
        if let Some(id) = self.elements.take() {
            g.delete_buffer(id)
        }
        if let Some(id) = self.attrs.take() {
            g.delete_buffer(id)
        }
        self.keys.clear();
        self.order.clear();
        self.starts.clear();
        self.vertices.clear();
    }
    unsafe fn prepare(&mut self, g: &gl::Context, p: &Frame<'_>, stats: &mut Stats) -> Result<()> {
        if self.matches(p) {
            return Ok(());
        }
        self.purge(g);
        let first = &mut self.vertices;
        let mut attr = Vec::new();
        for mesh in p.meshes {
            if mesh.tile.iter().any(|&n| n > 8192) {
                return Err(Error::Limit("GLES icon rectangle"));
            }
            first.push(attr.len() / 16);
            self.keys.push(Fixed {
                tile: mesh.tile,
                grid: mesh.topology.grid,
            });
            let tile = mesh.tile.map(|i| i as u16);
            for pos in &mesh.topology.uv {
                attr.extend_from_slice(&(pos.x as f32).to_ne_bytes());
                attr.extend_from_slice(&(pos.y as f32).to_ne_bytes());
                for c in tile {
                    attr.extend_from_slice(&c.to_ne_bytes())
                }
            }
        }
        let mut indices = Vec::new();
        for op in p.ops {
            self.starts.push((indices.len() / 2) as i32);
            if let Some(i) = op.mesh() {
                for &j in &p.meshes[i].topology.indices {
                    let idx = first[i] + j as usize;
                    if idx >= 65535 {
                        return Err(Error::Limit("GLES index buffer"));
                    }
                    indices.extend_from_slice(&(idx as u16).to_ne_bytes());
                }
            }
        }
        self.starts.push((indices.len() / 2) as i32);
        self.attrs = Some(gpu(g.create_buffer())?);
        g.bind_buffer(gl::ARRAY_BUFFER, self.attrs);
        g.buffer_data_u8_slice(gl::ARRAY_BUFFER, &attr, gl::STATIC_DRAW);
        self.elements = Some(gpu(g.create_buffer())?);
        g.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, self.elements);
        g.buffer_data_u8_slice(gl::ELEMENT_ARRAY_BUFFER, &indices, gl::STATIC_DRAW);
        check(g, "static mesh layout")?;
        self.order.extend_from_slice(p.ops);
        stats.layout_uploads += 1;
        stats.layout_bytes += (attr.len() + indices.len()) as u64;
        Ok(())
    }
}
// The program stays bound for one mesh pass. Values belong to the program,
// not to an FBO. Never carry these shadows over to a new pass or context.
fn changed<T: Eq>(last: &mut Option<T>, next: T) -> bool {
    if last.as_ref() == Some(&next) {
        return false;
    }
    *last = Some(next);
    true
}
#[derive(Default)]
struct MaterialUniforms {
    mode: Option<u32>,
    mask: Option<bool>,
    clips: Option<usize>,
    alpha: Option<u32>,
    gray: Option<u32>,
    gain: Option<[u32; 4]>,
}

struct Uniforms {
    canvas: Option<Loc>,
    size: Option<Loc>,
    gain: Option<Loc>,
    gray: Option<Loc>,
    alpha: Option<Loc>,
    mode: Option<Loc>,
    mask: Option<Loc>,
    clips: Option<Loc>,
    smooth: Option<Loc>,
    filtered: Option<Loc>,
}
impl Uniforms {
    unsafe fn get(g: &gl::Context, p: Program) -> Self {
        g.use_program(Some(p));
        let u = |n: &str| g.get_uniform_location(p, n);
        for (i, s) in ["atlas", "m0", "m1", "m2", "m3", "backdrop"]
            .iter()
            .enumerate()
        {
            g.uniform_1_i32(u(s).as_ref(), i as i32);
        }
        Self {
            canvas: u("canvas"),
            size: u("atlasSize"),
            gain: u("gain"),
            gray: u("grey"),
            alpha: u("alpha"),
            mode: u("mode"),
            mask: u("maskDraw"),
            clips: u("clipCount"),
            smooth: u("smoothPixels"),
            filtered: u("nativeFilter"),
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProgramPath {
    Copy,
    Fetch300,
    Fetch100,
    Backdrop,
}
unsafe fn compile(g: &gl::Context, path: ProgramPath) -> Result<(Program, Uniforms)> {
    let program = gpu(g.create_program())?;
    let code = || -> Result<()> {
        let (vertex, fragment) = match path {
            ProgramPath::Fetch300 => (
                concat!("#version 300 es\n", include_str!("mesh.vert")),
                concat!(
                    "#version 300 es\n#define COHERENT_FETCH 1\n",
                    include_str!("mesh.frag")
                ),
            ),
            ProgramPath::Fetch100 => (
                include_str!("mesh.vert"),
                concat!("#define COHERENT_FETCH 1\n", include_str!("mesh.frag")),
            ),
            ProgramPath::Copy => (
              "attribute vec2 pos; varying highp vec2 uv; void main(){uv=pos*0.5+0.5;gl_Position=vec4(pos,0.,1.);}",
              "precision highp float; varying highp vec2 uv; uniform sampler2D origin; void main(){gl_FragColor=texture2D(origin,uv);}",
            ),
            ProgramPath::Backdrop => (include_str!("mesh.vert"), include_str!("mesh.frag")),
        };
        for (kind, src) in [(gl::VERTEX_SHADER, vertex), (gl::FRAGMENT_SHADER, fragment)] {
            let s = gpu(g.create_shader(kind))?;
            g.shader_source(s, src);
            g.compile_shader(s);
            if !g.get_shader_compile_status(s) {
                #[cfg(target_os = "linux")]
                if std::env::var_os("SERICA_FETCH_TRACE").is_some() {
                    eprintln!(
                        "{path:?} shader {kind:x} compile: {}",
                        g.get_shader_info_log(s)
                    );
                }
                g.delete_shader(s);
                return Err(Error::Unsupported("GLES mesh shader"));
            }
            g.attach_shader(program, s);
            g.delete_shader(s);
        }
        g.bind_attrib_location(program, 0, "pos");
        g.bind_attrib_location(program, 1, "tex");
        g.bind_attrib_location(program, 2, "region");
        g.link_program(program);
        if !g.get_program_link_status(program) {
            #[cfg(target_os = "linux")]
            if std::env::var_os("SERICA_FETCH_TRACE").is_some() {
                eprintln!("{path:?} program link: {}", g.get_program_info_log(program));
            }
            return Err(Error::Unsupported("GLES mesh program"));
        }
        Ok(())
    };
    if let Err(e) = code() {
        g.delete_program(program);
        return Err(e);
    }
    Ok((program, Uniforms::get(g, program)))
}
struct Atlas {
    key: usize,
    model: Weak<Model>,
    device: Rc<Device>,
    texture: Tex,
    bc3: bool,
}
impl Drop for Atlas {
    fn drop(&mut self) {
        if self.device.is_current() {
            // SAFETY: only this thread can release the final Rc.
            unsafe { self.device.gl.delete_texture(self.texture) }
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fetch {
    Backdrop,
    Disjoint,
    Ordered,
}
fn coherence(pixels: &[u8; 16], complete: bool, valid: bool) -> Fetch {
    const BOTH: [u8; 8] = [192, 48, 0, 255, 192, 48, 0, 255];
    const FIRST: [u8; 8] = [128, 32, 0, 255, 128, 32, 0, 255];
    // Top-left input coordinates are flipped by the vertex shader.
    // glReadPixels begins at the bottom, the row written by two draws.
    if !complete || !valid || pixels[..8] != BOTH {
        return Fetch::Backdrop;
    }
    if pixels[8..] == BOTH {
        Fetch::Ordered
    } else if pixels[8..] == FIRST {
        Fetch::Disjoint
    } else {
        Fetch::Backdrop
    }
}
struct Pipeline {
    fetch: Fetch,
    dev: Rc<Device>,
    pair: (Program, Uniforms),
    fetch_version: u16,
    compile_failed: bool,
    probe_failed: bool,
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        if self.dev.is_current() {
            // SAFETY: program names never cross the creating context.
            unsafe { self.dev.gl.delete_program(self.pair.0) }
        }
    }
}
impl Pipeline {
    unsafe fn acquire(
        dev: &Rc<Device>,
        fbo: Fbo,
        stats: &mut Stats,
        array: Option<gl::NativeVertexArray>,
    ) -> Result<Option<Rc<Self>>> {
        if let Some(current) = dev.pipeline.borrow().upgrade() {
            stats.program_shares += 1;
            stats.fetch_version = current.fetch_version;
            stats.fetch_disjoint_only = current.fetch == Fetch::Disjoint;
            stats.fetch_compile_failed = current.compile_failed;
            stats.fetch_probe_failed = current.probe_failed;
            stats.shader_rejected =
                current.fetch_version == 0 && (current.compile_failed || current.probe_failed);
            return Ok(Some(current));
        }
        let g = &dev.gl;
        let units = g.get_parameter_i32(gl::MAX_TEXTURE_IMAGE_UNITS);
        let claimed = g
            .supported_extensions()
            .contains("GL_EXT_shader_framebuffer_fetch")
            && units >= 5;
        let mut selected = None;
        let mut fetch = Fetch::Backdrop;
        if claimed {
            for path in [ProgramPath::Fetch300, ProgramPath::Fetch100] {
                if path == ProgramPath::Fetch300 && g.version().major < 3 {
                    continue;
                }
                let Ok(pair) = compile(g, path) else {
                    stats.fetch_compile_failed = true;
                    continue;
                };
                let capability = match probe_fetch(g, fbo, &pair, array) {
                    Ok(mode) => mode,
                    Err(e) => {
                        g.delete_program(pair.0);
                        return Err(e);
                    }
                };
                if capability == Fetch::Ordered
                    || (capability == Fetch::Disjoint
                        && g.version().major >= 3
                        && g.get_parameter_i32(gl::SUBPIXEL_BITS) >= 4)
                {
                    fetch = capability;
                    stats.fetch_disjoint_only = fetch == Fetch::Disjoint;
                    stats.fetch_version = if path == ProgramPath::Fetch300 {
                        300
                    } else {
                        100
                    };
                    selected = Some(pair);
                    break;
                }
                stats.fetch_probe_failed = true;
                g.delete_program(pair.0);
            }
        }
        stats.shader_rejected = claimed && selected.is_none();
        if selected.is_none() && units >= 6 {
            selected = compile(g, ProgramPath::Backdrop).ok()
        }
        let Some(pair) = selected else {
            return Ok(None);
        };
        let pipeline = Rc::new(Self {
            fetch,
            dev: dev.clone(),
            pair,
            fetch_version: stats.fetch_version,
            compile_failed: stats.fetch_compile_failed,
            probe_failed: stats.fetch_probe_failed,
        });
        *dev.pipeline.borrow_mut() = Rc::downgrade(&pipeline);
        Ok(Some(pipeline))
    }
}
struct Targets {
    attachments: Vec<(Tex, Fbo)>,
    size: [u32; 2],
    output: [Option<Tex>; 2],
    active: usize,
    back: Option<Tex>,
    masks: Vec<Option<Tex>>,
}
impl Targets {
    fn new() -> Self {
        Self {
            attachments: Vec::new(),
            size: [0; 2],
            output: [None; 2],
            active: 0,
            back: None,
            masks: vec![],
        }
    }
    unsafe fn purge(&mut self, g: &gl::Context) {
        for (_, fb) in self.attachments.drain(..) {
            g.delete_framebuffer(fb);
        }
        if let Some(t) = self.back.take() {
            g.delete_texture(t)
        }
        for t in self.output.iter_mut().chain(self.masks.iter_mut()) {
            if let Some(t) = t.take() {
                g.delete_texture(t)
            }
        }
        self.masks.clear();
        self.size = [0; 2];
    }
    /// Output and stencil textures are immutable in size and format for
    /// their entire lifetime. Validate each private attachment exactly once.
    unsafe fn bind(
        &mut self,
        g: &gl::Context,
        t: Tex,
        clear: Option<[u8; 4]>,
        samplers: &mut [Option<Tex>; 4],
    ) -> Result<()> {
        for (i, slot) in samplers.iter_mut().enumerate() {
            if *slot == Some(t) {
                g.active_texture(gl::TEXTURE1 + i as u32);
                g.bind_texture(gl::TEXTURE_2D, None);
                *slot = None;
            }
        }
        if let Some(&(_, fb)) = self.attachments.iter().find(|(tex, _)| *tex == t) {
            g.bind_framebuffer(gl::FRAMEBUFFER, Some(fb));
        } else {
            let fb = gpu(g.create_framebuffer())?;
            g.bind_framebuffer(gl::FRAMEBUFFER, Some(fb));
            g.framebuffer_texture_2d(
                gl::FRAMEBUFFER,
                gl::COLOR_ATTACHMENT0,
                gl::TEXTURE_2D,
                Some(t),
                0,
            );
            if g.check_framebuffer_status(gl::FRAMEBUFFER) != gl::FRAMEBUFFER_COMPLETE {
                g.delete_framebuffer(fb);
                return Err(Error::Invalid("incomplete actor framebuffer"));
            }
            self.attachments.push((t, fb));
        }
        if let Some(c) = clear {
            let [r, gc, b, a] = c.map(|v| v as f32 / 255.);
            g.clear_color(r, gc, b, a);
            g.clear(gl::COLOR_BUFFER_BIT);
        }
        Ok(())
    }
    unsafe fn next(&mut self, g: &gl::Context, p: &Frame<'_>, fast: bool) -> Result<Tex> {
        if self.size != [p.width, p.height] {
            self.purge(g);
            self.size = [p.width, p.height];
        }
        let ix = 1 - self.active;
        if self.output[ix].is_none() {
            self.output[ix] = Some(texture(g, p.width, p.height, TextureInput::Output)?)
        }
        if fast {
            self.masks.resize(self.masks.len().max(p.mask_count), None);
            for &op in p.ops {
                if let Op::BeginMask(id) = op {
                    if self.masks[id].is_none() {
                        self.masks[id] = Some(texture(g, p.width, p.height, TextureInput::Scratch)?)
                    }
                }
            }
        }
        Ok(self.output[ix].unwrap())
    }
}
enum TextureInput<'a> {
    Output,
    Scratch,
    Rgba(&'a [u8]),
    Bc3(&'a [u8]),
}

unsafe fn texture(g: &gl::Context, w: u32, h: u32, input: TextureInput<'_>) -> Result<Tex> {
    let t = gpu(g.create_texture())?;
    g.active_texture(gl::TEXTURE0);
    g.bind_texture(gl::TEXTURE_2D, Some(t));
    let set = |name, v: u32| g.tex_parameter_i32(gl::TEXTURE_2D, name, v as i32);
    set(gl::TEXTURE_WRAP_S, gl::CLAMP_TO_EDGE);
    set(gl::TEXTURE_WRAP_T, gl::CLAMP_TO_EDGE);
    // The host samples the actor at fractional stage coordinates. Scratch
    // buffers and RGBA atlases are addressed by exact texel centers instead.
    let f = match input {
        TextureInput::Output | TextureInput::Bc3(_) => gl::LINEAR,
        TextureInput::Scratch | TextureInput::Rgba(_) => gl::NEAREST,
    };
    set(gl::TEXTURE_MIN_FILTER, f);
    set(gl::TEXTURE_MAG_FILTER, f);
    if let TextureInput::Bc3(block) = input {
        g.compressed_tex_image_2d(
            gl::TEXTURE_2D,
            0,
            0x83f3_i32,
            w as i32,
            h as i32,
            0,
            block.len() as i32,
            block,
        );
    } else {
        let data = if let TextureInput::Rgba(bytes) = input {
            Some(bytes)
        } else {
            None
        };
        g.tex_image_2d(
            gl::TEXTURE_2D,
            0,
            gl::RGBA as i32,
            w as i32,
            h as i32,
            0,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            gl::PixelUnpackData::Slice(data),
        );
    }
    if let Err(e) = check(g, "GLES texture allocation") {
        g.delete_texture(t);
        return Err(e);
    }
    Ok(t)
}
fn flip_rows(data: &mut [u8], stride: usize, rows: usize) {
    for i in 0..rows / 2 {
        let (lo, hi) = data.split_at_mut((rows - 1 - i) * stride);
        lo[i * stride..][..stride].swap_with_slice(&mut hi[..stride]);
    }
}
/// A renderer belongs to one actor and its EGL context. The published texture
/// is stable until the next successful submission. The caller rebinds its
/// material, textures and vertex arrays before drawing its own scene.
pub struct Renderer {
    dev: Rc<Device>,
    model: Weak<Model>,
    start: Option<Rc<Pipeline>>,
    vbo: Buffer,
    layout: Layout,
    output: Targets,
    manual: Option<Box<current::Manual>>,
    atlases: Vec<Rc<Atlas>>,
    frame_atlases: Vec<(Tex, bool)>,
    fallback: Vec<u8>,
    xy: Vec<[f32; 2]>,
    bc3: bool,
    fetch: Fetch,
    guarded: bool,
    stats: Stats,
}
impl Renderer {
    pub fn new(dev: Rc<Device>) -> Result<Self> {
        Self::with_array(dev, None)
    }
    fn with_array(dev: Rc<Device>, array: Option<gl::NativeVertexArray>) -> Result<Self> {
        if !dev.is_current() {
            return Err(Error::Invalid("wrong GLES context"));
        }
        let g = &dev.gl;
        let extensions = g.supported_extensions();
        let bc3 = extensions.contains("GL_EXT_texture_compression_s3tc")
            || extensions.contains("GL_ANGLE_texture_compression_dxt5");
        let mut stats = Stats::default();
        let (vbo, start, fetch, guarded) = unsafe {
            let vbo = gpu(g.create_buffer())?;
            let fbo = match g.create_framebuffer() {
                Ok(t) => t,
                Err(_) => {
                    g.delete_buffer(vbo);
                    return Err(Error::Unsupported("mesh framebuffer"));
                }
            };
            let pipeline = Pipeline::acquire(&dev, fbo, &mut stats, array);
            g.delete_framebuffer(fbo);
            let start = match pipeline {
                Ok(start) => start,
                Err(e) => {
                    g.delete_buffer(vbo);
                    return Err(e);
                }
            };
            let fetch = start.as_ref().map_or(Fetch::Backdrop, |p| p.fetch);
            let guarded = g.get_parameter_i32(gl::SUBPIXEL_BITS) >= 4 && g.version().major >= 3;
            (vbo, start, fetch, guarded)
        };
        Ok(Self {
            dev,
            model: Weak::new(),
            fetch,
            guarded,
            vbo,
            start,
            layout: Layout::default(),
            output: Targets::new(),
            manual: None,
            atlases: vec![],
            frame_atlases: Vec::new(),
            fallback: Vec::new(),
            xy: vec![],
            bc3,
            stats,
        })
    }
    pub fn stats(&self) -> Stats {
        self.stats
    }
    /// Called only after an old handle is retired. No live borrowed output
    /// or simulation state is transferred between actors.
    pub(crate) fn rebind(&mut self, model: &Arc<Model>) -> bool {
        if !self.current() || !self.model.ptr_eq(&Arc::downgrade(model)) {
            return false;
        }
        self.stats = Stats {
            shader_rejected: self.stats.shader_rejected,
            fetch_version: self.stats.fetch_version,
            fetch_disjoint_only: self.stats.fetch_disjoint_only,
            fetch_compile_failed: self.stats.fetch_compile_failed,
            fetch_probe_failed: self.stats.fetch_probe_failed,
            ..Stats::default()
        };
        true
    }
    pub fn current(&self) -> bool {
        self.dev.is_current()
    }
    unsafe fn atlas(&mut self, image: &Texture) -> Result<(Tex, bool)> {
        let g = &self.dev.gl;
        let key = std::ptr::from_ref(image) as usize;
        if let Some(a) = self.atlases.iter().find(|a| a.key == key) {
            return Ok((a.texture, a.bc3));
        }
        let shared = self
            .dev
            .sheets
            .borrow()
            .get(&key)
            .and_then(|slot| slot.upgrade());
        if let Some(a) = shared.filter(|a| a.model.ptr_eq(&self.model)) {
            let result = (a.texture, a.bc3);
            self.atlases.push(a);
            self.stats.atlas_shares += 1;
            return Ok(result);
        }
        let bc3 = self.bc3 && !image.bc3.is_empty();
        image.rgba_bytes()?;
        let bytes;
        let data = if bc3 {
            &image.bc3
        } else if !image.bc3.is_empty() {
            bytes = crate::motion::decode_psb_bc3(image.width, image.height, &image.bc3)?;
            &bytes
        } else {
            &image.rgba
        };
        let input = if bc3 {
            TextureInput::Bc3(data)
        } else {
            TextureInput::Rgba(data)
        };
        let id = texture(g, image.width, image.height, input)?;
        let atlas = Rc::new(Atlas {
            device: self.dev.clone(),
            model: self.model.clone(),
            key,
            texture: id,
            bc3,
        });
        let mut index = self.dev.sheets.borrow_mut();
        if index.len() >= 256 {
            index.retain(|_, a| a.strong_count() > 0);
        }
        if index.len() < 256 {
            index.insert(key, Rc::downgrade(&atlas));
        }
        self.atlases.push(atlas);
        self.stats.atlas_uploads += 1;
        Ok((id, bc3))
    }

    /// Draw straight-alpha RGBA into a borrowed GL texture. Texture y=0 is
    /// bottom. Actor geometry, CPU buffers and viewports use a top-left origin.
    pub fn render(&mut self, p: &Frame<'_>) -> Result<u32> {
        if !self.current() {
            return Err(Error::Invalid("wrong EGL owner"));
        }
        let dev = self.dev.clone();
        let g = &dev.gl;
        // SAFETY: Device::attach requires a live context. current() above
        // checks the calling thread and EGL handle before touching its objects.
        unsafe {
            let saved = Framebuffers::capture(g);
            state(g, None);
            let result = self.draw(p);
            drop(saved);
            g.active_texture(gl::TEXTURE0);
            result
        }
    }
    fn prepare_mesh(&mut self, p: &Frame) -> bool {
        if !self.model.ptr_eq(&Arc::downgrade(p.model)) {
            self.model = Arc::downgrade(p.model);
            self.atlases.clear();
        }
        self.start.is_some()
            && p.meshes.iter().map(|m| m.positions.len()).sum::<usize>() <= 65535
            && p.meshes.iter().all(|m| {
                m.masks.len() <= 4 && m.material.corners.is_none() && m.material.mode < 268
            })
            && p.ops
                .iter()
                .filter_map(|op| op.mesh())
                .map(|i| p.meshes[i].topology.indices.len())
                .sum::<usize>()
                <= 524288
    }
    unsafe fn draw(&mut self, p: &Frame<'_>) -> Result<u32> {
        let w = p.width as i32;
        let h = p.height as i32;
        let gl_ok = self.prepare_mesh(p);
        if self.output.size != [p.width, p.height] {
            // Replacing a surface must not discard the last published image on
            // allocation failure. Old attachments stay alive until commit.
            let dev = self.dev.clone();
            let g = &dev.gl;
            let old = std::mem::replace(&mut self.output, Targets::new());
            return match self.submit(p, w, h, gl_ok) {
                Ok(id) => {
                    let mut old = old;
                    old.purge(g);
                    Ok(id)
                }
                Err(e) => {
                    self.output.purge(g);
                    self.output = old;
                    Err(e)
                }
            };
        }
        self.submit(p, w, h, gl_ok)
    }
    unsafe fn submit(&mut self, p: &Frame<'_>, w: i32, h: i32, gl_ok: bool) -> Result<u32> {
        let dev = self.dev.clone();
        let g = &dev.gl;
        let target = self.output.next(g, p, gl_ok)?;
        if gl_ok {
            self.mesh_pass(p, target, w, h, Some(p.clear))?;
        } else {
            self.cpu_pass(p, target, None)?;
        }
        check(g, "actor submission")?;
        self.output.active = 1 - self.output.active;
        self.stats.frames += 1;
        self.stats.cpu_frames += u64::from(!gl_ok);
        Ok(target.0.get())
    }
    unsafe fn cpu_pass(
        &mut self,
        p: &Frame<'_>,
        target: Tex,
        origin: Option<[i32; 2]>,
    ) -> Result<()> {
        let g = &self.dev.gl;
        let (w, h) = (p.width as i32, p.height as i32);
        let stride = p.width as usize * 4;
        let len = stride * p.height as usize;
        let mut data = std::mem::take(&mut self.fallback);
        data.clear();
        data.resize(len, 0);
        if let Some([x, y]) = origin {
            g.read_pixels(
                x,
                y,
                w,
                h,
                gl::RGBA,
                gl::UNSIGNED_BYTE,
                gl::PixelPackData::Slice(Some(&mut data)),
            );
            check(g, "read actor background")?;
            flip_rows(&mut data, stride, p.height as usize);
            crate::render::render_pixels(p, &mut data, stride, false)?;
        } else {
            crate::render::render(p, &mut data, stride)?;
        }
        flip_rows(&mut data, stride, p.height as usize);
        g.active_texture(gl::TEXTURE0);
        g.bind_texture(gl::TEXTURE_2D, Some(target));
        g.tex_sub_image_2d(
            gl::TEXTURE_2D,
            0,
            0,
            0,
            w,
            h,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            gl::PixelUnpackData::Slice(Some(&data)),
        );
        if data.capacity() <= 4 << 20 {
            self.fallback = data;
        }
        Ok(())
    }
    unsafe fn mesh_pass(
        &mut self,
        p: &Frame<'_>,
        target: Tex,
        w: i32,
        h: i32,
        clear: Option<[u8; 4]>,
    ) -> Result<()> {
        let dev = self.dev.clone();
        let g = &dev.gl;
        self.frame_atlases.clear();
        for image in &p.atlases {
            let bound = self.atlas(image)?;
            self.frame_atlases.push(bound);
        }
        if self.fetch == Fetch::Backdrop && self.output.back.is_none() {
            self.output.back = Some(texture(g, p.width, p.height, TextureInput::Scratch)?)
        }
        self.layout.prepare(g, p, &mut self.stats)?;
        self.xy.clear();
        for m in p.meshes {
            self.xy
                .extend(m.positions.iter().map(|v| [v.x as f32, v.y as f32]));
        }
        // [f32;2] is contiguous and contains no padding. GL consumes all
        // bytes before glBufferData returns and does not keep our pointer.
        let stream = std::slice::from_raw_parts(self.xy.as_ptr().cast::<u8>(), self.xy.len() * 8);
        self.stats.position_bytes += stream.len() as u64;
        g.bind_buffer(gl::ARRAY_BUFFER, Some(self.vbo));
        g.buffer_data_u8_slice(gl::ARRAY_BUFFER, stream, gl::STREAM_DRAW);
        g.vertex_attrib_pointer_f32(0, 2, gl::FLOAT, false, 8, 0);
        g.bind_buffer(gl::ARRAY_BUFFER, self.layout.attrs);
        g.vertex_attrib_pointer_f32(1, 2, gl::FLOAT, false, 16, 0);
        g.vertex_attrib_pointer_f32(2, 4, gl::UNSIGNED_SHORT, false, 16, 8);
        for i in 0..3 {
            g.enable_vertex_attrib_array(i)
        }
        g.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, self.layout.elements);
        let (program, u) = &self
            .start
            .as_ref()
            .ok_or(Error::Invalid("mesh program"))?
            .pair;
        g.use_program(Some(*program));
        g.uniform_2_f32(u.canvas.as_ref(), w as f32, h as f32);
        g.uniform_1_i32(u.smooth.as_ref(), p.smooth as i32);
        g.viewport(0, 0, w, h);
        let mut samplers = [None; 4];
        self.output.bind(g, target, clear, &mut samplers)?;
        if self.fetch == Fetch::Backdrop {
            g.active_texture(gl::TEXTURE5);
            g.bind_texture(gl::TEXTURE_2D, self.output.back);
        }
        let mut current = target;
        let mut bound_atlas = None;
        let mut last = MaterialUniforms::default();
        let mut i = 0;
        while i < p.ops.len() {
            let (index, mask, dest, next) = match p.ops[i] {
                Op::BeginMask(k) => {
                    let t = self.output.masks[k].ok_or(Error::Invalid("empty mask attachment"))?;
                    self.output.bind(g, t, Some([0; 4]), &mut samplers)?;
                    current = t;
                    self.stats.masks += 1;
                    i += 1;
                    continue;
                }
                Op::EndMask(_) => {
                    i += 1;
                    continue;
                }
                Op::Mask(k, n) => (
                    n,
                    true,
                    self.output.masks[k].ok_or(Error::Invalid("missing mask"))?,
                    i + 1,
                ),
                Op::Color(n) => (n, false, target, p.run_end(i)),
            };
            if current != dest {
                self.output.bind(g, dest, None, &mut samplers)?;
                current = dest
            }
            let mesh = &p.meshes[index];
            let mat = &mesh.material;
            let tex = p.atlases[mesh.atlas];
            let (image, hardware) = self.frame_atlases[mesh.atlas];
            // switch() touches only mask units; atlas and scratch bindings
            // are stable inside this submission, never across host draws.
            if bound_atlas != Some(mesh.atlas) {
                g.active_texture(gl::TEXTURE0);
                g.bind_texture(gl::TEXTURE_2D, Some(image));
                g.uniform_2_f32(u.size.as_ref(), tex.width as f32, tex.height as f32);
                g.uniform_1_i32(u.filtered.as_ref(), hardware as i32);
                bound_atlas = Some(mesh.atlas);
            }
            if changed(&mut last.mode, mat.mode) {
                g.uniform_1_i32(u.mode.as_ref(), mat.mode as i32);
            }
            if changed(&mut last.mask, mask) {
                g.uniform_1_i32(u.mask.as_ref(), mask as i32);
            }
            if changed(&mut last.clips, mesh.masks.len()) {
                g.uniform_1_i32(u.clips.as_ref(), mesh.masks.len() as i32);
            }
            let alpha = mat.opacity as f32;
            let gray = mat.gray as f32;
            let gain = mat.gain.map(|v| v as f32);
            if changed(&mut last.alpha, alpha.to_bits()) {
                g.uniform_1_f32(u.alpha.as_ref(), alpha);
            }
            if changed(&mut last.gray, gray.to_bits()) {
                g.uniform_1_f32(u.gray.as_ref(), gray);
            }
            if changed(&mut last.gain, gain.map(f32::to_bits)) {
                g.uniform_4_f32_slice(u.gain.as_ref(), &gain);
            }
            for (k, id) in mesh.masks.iter().enumerate() {
                let mask_texture = self.output.masks[*id];
                if samplers[k] != mask_texture {
                    g.active_texture(gl::TEXTURE1 + k as u32);
                    g.bind_texture(gl::TEXTURE_2D, mask_texture);
                    samplers[k] = mask_texture;
                }
            }
            let first = self.layout.starts[i];
            let count = self.layout.starts[next] - first;
            if self.fetch == Fetch::Ordered {
                g.draw_elements(gl::TRIANGLES, count, gl::UNSIGNED_SHORT, first * 2);
                self.stats.triangles += count as u64 / 3;
                self.stats.draw_calls += 1;
            } else {
                let copy = self.fetch == Fetch::Backdrop;
                if copy {
                    g.active_texture(gl::TEXTURE5);
                }
                use crate::injectivity::{partition, Region};
                let mut submit = |run: Region| {
                    if copy {
                        let [x, top, dx, dy] = run.rect;
                        let y = h - top - dy;
                        g.copy_tex_sub_image_2d(gl::TEXTURE_2D, 0, x, y, x, y, dx, dy);
                        self.stats.backdrop_copies += 1;
                    }
                    g.draw_elements(gl::TRIANGLES, run.len, gl::UNSIGNED_SHORT, run.start * 2);
                    self.stats.triangles += run.len as u64 / 3;
                    self.stats.draw_calls += 1;
                };
                let mut pending: Option<Region> = None;
                for j in i..next {
                    let n = p.ops[j]
                        .mesh()
                        .ok_or(Error::Invalid("mesh group boundary"))?;
                    let vertex = self.layout.vertices[n];
                    let mesh = &p.meshes[n];
                    let points = &self.xy[vertex..vertex + mesh.positions.len()];
                    let offset = self.layout.starts[j];
                    if !copy
                        && self.guarded
                        && crate::injectivity::single_sheet(points, mesh.topology.grid)
                    {
                        if let Some(pending) = pending.take() {
                            submit(pending);
                        }
                        submit(Region {
                            rect: [0; 4],
                            start: offset,
                            len: self.layout.starts[j + 1] - offset,
                        });
                        continue;
                    }
                    partition(
                        points,
                        mesh.topology.grid,
                        [w, h],
                        self.guarded,
                        |mut region| {
                            region.start += offset;
                            if let Some(last) = pending.as_mut() {
                                if self.guarded && last.merge(region) {
                                    return;
                                }
                                submit(*last);
                            }
                            pending = Some(region);
                        },
                    );
                }
                if let Some(last) = pending {
                    submit(last);
                }
            }
            i = next;
        }
        Ok(())
    }
}

unsafe fn state(g: &gl::Context, array: Option<gl::NativeVertexArray>) {
    if g.version().major >= 3 {
        g.bind_vertex_array(array);
        g.bind_buffer(gl::PIXEL_UNPACK_BUFFER, None);
        g.bind_buffer(gl::PIXEL_PACK_BUFFER, None);
        for param in [
            gl::UNPACK_ROW_LENGTH,
            gl::UNPACK_SKIP_ROWS,
            gl::UNPACK_SKIP_PIXELS,
            gl::PACK_ROW_LENGTH,
            gl::PACK_SKIP_ROWS,
            gl::PACK_SKIP_PIXELS,
        ] {
            g.pixel_store_i32(param, 0)
        }
        for i in 0..6 {
            g.bind_sampler(i, None)
        }
        g.disable(gl::RASTERIZER_DISCARD);
    }
    for i in 0..6 {
        g.active_texture(gl::TEXTURE0 + i);
        g.bind_texture(gl::TEXTURE_2D, None)
    }
    g.active_texture(gl::TEXTURE0);
    g.pixel_store_i32(gl::UNPACK_ALIGNMENT, 1);
    g.pixel_store_i32(gl::PACK_ALIGNMENT, 1);
    for cap in [
        gl::SCISSOR_TEST,
        gl::BLEND,
        gl::DEPTH_TEST,
        gl::CULL_FACE,
        gl::STENCIL_TEST,
        gl::DITHER,
        gl::SAMPLE_ALPHA_TO_COVERAGE,
        gl::SAMPLE_COVERAGE,
    ] {
        g.disable(cap)
    }
    g.color_mask(true, true, true, true);
}

unsafe fn probe_fetch(
    g: &gl::Context,
    fbo: Fbo,
    program: &(Program, Uniforms),
    array: Option<gl::NativeVertexArray>,
) -> Result<Fetch> {
    // Optional acceleration can fall back on an unsupported allocation,
    // but must not consume a lost context before the host sees it.
    let fallback = |e| match e {
        Error::Invalid(CONTEXT_LOST) => Err(e),
        _ => Ok(Fetch::Backdrop),
    };
    let original = Framebuffers::capture(g);
    state(g, array);
    let target = match texture(g, 2, 2, TextureInput::Scratch) {
        Ok(t) => t,
        Err(e) => return fallback(e),
    };
    let sample = match texture(g, 1, 1, TextureInput::Rgba(&[255, 64, 0, 128])) {
        Ok(t) => t,
        Err(e) => {
            g.delete_texture(target);
            return fallback(e);
        }
    };
    let Ok(vertices) = g.create_buffer() else {
        g.delete_texture(sample);
        g.delete_texture(target);
        return Ok(Fetch::Backdrop);
    };
    g.bind_framebuffer(gl::FRAMEBUFFER, Some(fbo));
    g.framebuffer_texture_2d(
        gl::FRAMEBUFFER,
        gl::COLOR_ATTACHMENT0,
        gl::TEXTURE_2D,
        Some(target),
        0,
    );
    let complete = g.check_framebuffer_status(gl::FRAMEBUFFER) == gl::FRAMEBUFFER_COMPLETE;
    let mut pixels = [0u8; 16];
    if complete {
        g.viewport(0, 0, 2, 2);
        g.clear_color(0., 0., 0., 1.);
        g.clear(gl::COLOR_BUFFER_BIT);
        let (program, u) = program;
        g.use_program(Some(*program));
        g.uniform_2_f32(u.canvas.as_ref(), 2., 2.);
        g.uniform_2_f32(u.size.as_ref(), 1., 1.);
        g.uniform_4_f32(u.gain.as_ref(), 1., 1., 1., 1.);
        g.uniform_1_f32(u.alpha.as_ref(), 1.);
        g.enable_vertex_attrib_array(0);
        g.disable_vertex_attrib_array(1);
        g.disable_vertex_attrib_array(2);
        g.vertex_attrib_2_f32(1, 0.5, 0.5);
        g.vertex_attrib_4_f32(2, 0., 0., 1., 1.);
        g.bind_buffer(gl::ARRAY_BUFFER, Some(vertices));
        // Test overlap within one draw separately from two distinct draws.
        let xy = [
            0f32, 0., 4., 0., 0., 4., 0., 0., 2., 0., 0., 1., 0., 1., 2., 0., 2., 1., 0., 1., 2.,
            1., 0., 2., 0., 2., 2., 1., 2., 2.,
        ];
        let bytes =
            std::slice::from_raw_parts(xy.as_ptr().cast::<u8>(), std::mem::size_of_val(&xy));
        g.buffer_data_u8_slice(gl::ARRAY_BUFFER, bytes, gl::STATIC_DRAW);
        g.vertex_attrib_pointer_f32(0, 2, gl::FLOAT, false, 8, 0);
        g.draw_arrays(gl::TRIANGLES, 0, 9);
        g.draw_arrays(gl::TRIANGLES, 9, 6);
        g.read_pixels(
            0,
            0,
            2,
            2,
            gl::RGBA,
            gl::UNSIGNED_BYTE,
            gl::PixelPackData::Slice(Some(&mut pixels)),
        );
        // If a driver can fetch only between distinct draw calls, also
        // verify destination alpha and a red mask with zero alpha. No
        // intervening fence, read or framebuffer change between draws.
        if coherence(&pixels, complete, true) == Fetch::Disjoint {
            for (mask, expected) in [(0, [255, 64, 0, 192]), (1, [192, 0, 0, 0])] {
                g.clear_color(0., 0., 0., 0.);
                g.clear(gl::COLOR_BUFFER_BIT);
                g.uniform_1_i32(u.mask.as_ref(), mask);
                g.draw_arrays(gl::TRIANGLES, 0, 3);
                g.draw_arrays(gl::TRIANGLES, 0, 3);
                let mut sample = [0u8; 16];
                g.read_pixels(
                    0,
                    0,
                    2,
                    2,
                    gl::RGBA,
                    gl::UNSIGNED_BYTE,
                    gl::PixelPackData::Slice(Some(&mut sample)),
                );
                if sample.as_chunks::<4>().0.iter().any(|&p| p != expected) {
                    pixels.fill(0);
                    break;
                }
            }
            g.uniform_1_i32(u.mask.as_ref(), 0);
        }
    }
    g.framebuffer_texture_2d(
        gl::FRAMEBUFFER,
        gl::COLOR_ATTACHMENT0,
        gl::TEXTURE_2D,
        None,
        0,
    );
    drop(original);
    g.delete_buffer(vertices);
    g.delete_texture(sample);
    g.delete_texture(target);
    let error = g.get_error();
    #[cfg(target_os = "linux")]
    if std::env::var_os("SERICA_FETCH_TRACE").is_some() {
        eprintln!(
            "framebuffer fetch synthetic 2x2 complete={complete} error={error:x} pixels={pixels:?}"
        );
    }
    if error == 0x0507 {
        return Err(Error::Invalid(CONTEXT_LOST));
    }
    Ok(coherence(&pixels, complete, error == gl::NO_ERROR))
}
impl Drop for Renderer {
    fn drop(&mut self) {
        if !self.current() {
            return;
        }
        // SAFETY: all handles were allocated by this particular current context.
        unsafe {
            let g = &self.dev.gl;
            self.layout.purge(g);
            self.output.purge(g);
            if let Some(extra) = self.manual.as_mut() {
                extra.purge(g);
            }
            self.atlases.clear();
            g.delete_buffer(self.vbo);
        }
    }
}

#[cfg(test)]
mod probes {
    use super::*;
    #[test]
    fn context_loss_reaches_the_window_recovery_contract() {
        assert!(matches!(
            gl_status(0x0507, "actor submission"),
            Err(Error::Invalid("GLES context lost (0x0507)"))
        ));
        assert!(matches!(
            gl_status(0x0502, "actor submission"),
            Err(Error::Invalid("actor submission"))
        ));
        assert!(gl_status(gl::NO_ERROR, "actor submission").is_ok());
    }
    #[test]
    fn first_upload_and_mask_switches_are_not_elided() {
        for _ in 0..2 {
            let mut state = MaterialUniforms::default();
            assert!(changed(&mut state.mask, false));
            assert!(!changed(&mut state.mask, false));
            assert!(changed(&mut state.mask, true));
            assert!(changed(&mut state.mask, false));
            assert!(changed(&mut state.alpha, 0f32.to_bits()));
            assert!(changed(&mut state.alpha, (-0f32).to_bits()));
            assert!(!changed(&mut state.alpha, (-0f32).to_bits()));
        }
    }
    #[test]
    fn cross_draws_never_authorize_intra_draw_overlap() {
        let mut px = [
            192, 48, 0, 255, 192, 48, 0, 255, 128, 32, 0, 255, 128, 32, 0, 255,
        ];
        assert_eq!(coherence(&px, true, true), Fetch::Disjoint);
        assert_eq!(coherence(&px, true, false), Fetch::Backdrop);
        assert_eq!(coherence(&px, false, true), Fetch::Backdrop);
        px[14] = 4;
        assert_eq!(coherence(&px, true, true), Fetch::Backdrop);
        px.copy_within(0..8, 8);
        assert_eq!(coherence(&px, true, true), Fetch::Ordered);
        px[0] = 128;
        assert_eq!(coherence(&px, true, true), Fetch::Backdrop);
    }
}
