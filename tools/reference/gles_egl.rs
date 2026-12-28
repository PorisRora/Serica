// SPDX-License-Identifier: GPL-3.0-or-later
//! A probe-only EGL owner and readback FBO. No window system or linker-time
//! dependency on EGL. All objects stay on the creating thread.
use libloading::Library;
use std::{
    ffi::{c_char, c_void, CStr},
    marker::PhantomData,
    ptr::{null, null_mut},
    rc::Rc,
};

type Handle = *mut c_void;
type EglInt = i32;
type EglBool = u32;
type Checked<T> = Result<T, String>;
const END: i32 = 0x3038;
const SURFACELESS_MESA: u32 = 0x31dd;
const FBO: u32 = 0x8d40;
const BINDING: u32 = 0x8ca6;
const COLOR_ATTACHMENT0: u32 = 0x8ce0;
const TEXTURE_2D: u32 = 0x0de1;
const COMPLETE: u32 = 0x8cd5;
const RGBA: u32 = 0x1908;
const BYTE: u32 = 0x1401;
const PACK_ALIGNMENT: u32 = 0x0d05;
type PlatformDisplay = unsafe extern "C" fn(u32, Handle, *const isize) -> Handle;
type PlatformExt = unsafe extern "C" fn(u32, Handle, *const EglInt) -> Handle;
type Proc = unsafe extern "C" fn(*const c_char) -> *const c_void;

macro_rules! functions {
    ($name:ident { $($key:ident : $ty:ty = $symbol:literal),+ $(,)? }) => {
        struct $name { $($key:$ty,)+ _lib:Library }
        impl $name {
            // SAFETY: All signatures below use the Linux EGL/GLES C ABI.
            // The owning library is retained until all copied symbols expire.
            unsafe fn load(name:&str) -> Checked<Self> {
                let lib = Library::new(name).map_err(|e|format!("{name} unavailable ({e})"))?;
                Ok(Self {
                    $($key:*lib.get::<$ty>(concat!($symbol,"\0").as_bytes())
                        .map_err(|_|format!("missing {} in {name}",$symbol))?,)+
                    _lib:lib,
                })
            }
        }
    }
}
functions!(Egl {
    get_proc:unsafe extern "C" fn(*const c_char)->*const c_void = "eglGetProcAddress",
    init:unsafe extern "C" fn(Handle,*mut EglInt,*mut EglInt)->EglBool = "eglInitialize",
    bind_api:unsafe extern "C" fn(u32)->EglBool = "eglBindAPI",
    choose:unsafe extern "C" fn(Handle,*const EglInt,*mut Handle,EglInt,*mut EglInt)->EglBool = "eglChooseConfig",
    pbuffer:unsafe extern "C" fn(Handle,Handle,*const EglInt)->Handle = "eglCreatePbufferSurface",
    context:unsafe extern "C" fn(Handle,Handle,Handle,*const EglInt)->Handle = "eglCreateContext",
    bind:unsafe extern "C" fn(Handle,Handle,Handle,Handle)->EglBool = "eglMakeCurrent",
    current:unsafe extern "C" fn()->Handle = "eglGetCurrentContext",
    destroy_surface:unsafe extern "C" fn(Handle,Handle)->EglBool = "eglDestroySurface",
    destroy_ctx:unsafe extern "C" fn(Handle,Handle)->EglBool = "eglDestroyContext",
    terminate:unsafe extern "C" fn(Handle)->EglBool = "eglTerminate",
    release:unsafe extern "C" fn()->EglBool = "eglReleaseThread",
    error:unsafe extern "C" fn()->EglInt = "eglGetError",
});
functions!(Gl {
    get_string:unsafe extern "C" fn(u32)->*const u8 = "glGetString",
    get_int:unsafe extern "C" fn(u32,*mut i32) = "glGetIntegerv",
    generate:unsafe extern "C" fn(i32,*mut u32) = "glGenFramebuffers",
    bind:unsafe extern "C" fn(u32,u32) = "glBindFramebuffer",
    attach:unsafe extern "C" fn(u32,u32,u32,u32,i32) = "glFramebufferTexture2D",
    status:unsafe extern "C" fn(u32)->u32 = "glCheckFramebufferStatus",
    delete:unsafe extern "C" fn(i32,*const u32) = "glDeleteFramebuffers",
    store:unsafe extern "C" fn(u32,i32) = "glPixelStorei",
    bind_texture:unsafe extern "C" fn(u32,u32) = "glBindTexture",
    texture_param:unsafe extern "C" fn(u32,u32,*mut i32) = "glGetTexParameteriv",
    read:unsafe extern "C" fn(i32,i32,i32,i32,u32,u32,*mut c_void) = "glReadPixels",
    error:unsafe extern "C" fn()->u32 = "glGetError",
});

impl Egl {
    unsafe fn surfaceless(&self) -> Checked<Handle> {
        if let Ok(f) = self._lib.get::<PlatformDisplay>(b"eglGetPlatformDisplay\0") {
            let display = f(SURFACELESS_MESA, null_mut(), null());
            if !display.is_null() {
                return Ok(display);
            }
            (self.error)();
        }
        let get: Proc = self.get_proc;
        let raw = get(c"eglGetPlatformDisplayEXT".as_ptr());
        if !raw.is_null() {
            // SAFETY: this is the precise EXT entry point, whose attribute
            // array uses EGLint, unlike the EGL 1.5 EGLAttrib variant.
            let platform: PlatformExt = std::mem::transmute(raw);
            let display = platform(SURFACELESS_MESA, null_mut(), null());
            if !display.is_null() {
                return Ok(display);
            }
        }
        Err(self.failure("EGL_PLATFORM_SURFACELESS_MESA"))
    }
    fn failure(&self, what: &str) -> String {
        // SAFETY: querying the calling thread's error needs no bound context.
        format!("{what} unavailable (EGL 0x{:04x})", unsafe {
            (self.error)()
        })
    }
}
pub struct Offscreen {
    egl: Egl,
    gl: Gl,
    display: Handle,
    surface: Handle,
    context: Handle,
    fbo: u32,
    info: String,
    _local: PhantomData<Rc<()>>,
}
impl Offscreen {
    pub fn open(version: Option<i32>) -> Checked<Self> {
        // SAFETY: this standalone executable owns the EGL thread from the
        // initial call until Drop. C pointers only reference local arrays.
        unsafe {
            let egl = Egl::load("libEGL.so.1")?;
            let gl = Gl::load("libGLESv2.so.2")?;
            let display = egl.surfaceless()?;
            let (mut major, mut minor) = (0, 0);
            if (egl.init)(display, &mut major, &mut minor) == 0 {
                return Err(egl.failure("eglInitialize"));
            }
            let mut owner = Self {
                egl,
                gl,
                display,
                surface: null_mut(),
                context: null_mut(),
                fbo: 0,
                info: String::new(),
                _local: PhantomData,
            };
            if (owner.egl.bind_api)(0x30a0) == 0 {
                return Err(owner.egl.failure("OpenGL ES API"));
            }
            let mut failures = Vec::new();
            for v in [3, 2] {
                if version.is_some_and(|n| n != v) {
                    continue;
                }
                match owner.create(v) {
                    Ok(()) => {
                        let renderer = owner.string(0x1f01);
                        let vendor = owner.string(0x1f00);
                        let driver = owner.string(0x1f02);
                        owner.info = format!(
                            "EGL {major}.{minor}, ES{v} request, {driver}, {vendor}, {renderer}"
                        );
                        (owner.gl.generate)(1, &mut owner.fbo);
                        let err = (owner.gl.error)();
                        if err != 0 || owner.fbo == 0 {
                            return Err(format!("observer FBO unavailable (GL 0x{err:04x})"));
                        }
                        return Ok(owner);
                    }
                    Err(e) => failures.push(format!("ES{v} {e}")),
                }
            }
            Err(failures.join(", "))
        }
    }
    unsafe fn create(&mut self, v: i32) -> Checked<()> {
        let flags = if v == 3 { 0x40 } else { 4 };
        let cfg = [
            0x3033, 1, // Pbuffer
            0x3040, flags, 0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, // RGBA
            0x3032, 0, // no multisampling
            END,
        ];
        let mut config = null_mut();
        let mut n = 0;
        let e = &self.egl;
        let d = self.display;
        if (e.choose)(d, cfg.as_ptr(), &mut config, 1, &mut n) == 0 || n != 1 || config.is_null() {
            return Err(e.failure("RGBA8 pbuffer configuration"));
        }
        // All real draws go to textures, not to the small backing pbuffer.
        let surf = (e.pbuffer)(d, config, [0x3057, 4, 0x3056, 4, END].as_ptr());
        if surf.is_null() {
            return Err(e.failure("eglCreatePbufferSurface"));
        }
        let ctx = (e.context)(d, config, null_mut(), [0x3098, v, END].as_ptr());
        if ctx.is_null() {
            let error = e.failure("eglCreateContext");
            (e.destroy_surface)(d, surf);
            return Err(error);
        }
        if (e.bind)(d, surf, surf, ctx) == 0 {
            let error = e.failure("eglMakeCurrent");
            (e.destroy_ctx)(d, ctx);
            (e.destroy_surface)(d, surf);
            return Err(error);
        }
        self.surface = surf;
        self.context = ctx;
        Ok(())
    }
    unsafe fn string(&self, key: u32) -> String {
        let p = (self.gl.get_string)(key);
        if p.is_null() {
            return "unknown".into();
        }
        CStr::from_ptr(p.cast())
            .to_string_lossy()
            .replace(['\n', '\r', '\t'], " ")
    }
    pub fn info(&self) -> &str {
        &self.info
    }
    pub fn readback(&self, texture: u32, w: u32, h: u32, bytes: &mut Vec<u8>) -> Checked<()> {
        if texture == 0 || !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
            return Err("invalid observer image".into());
        }
        let stride = w as usize * 4;
        bytes.resize(stride * h as usize, 0);
        // SAFETY: The caller supplies the just-submitted color texture on
        // this thread. The observer exclusively owns the surrounding GL state.
        // Renderer::render resets GL_PACK_ROW_LENGTH/skips and the pack PBO.
        unsafe {
            if (self.egl.current)() != self.context {
                return Err("observer context not current".into());
            }
            let g = &self.gl;
            let prior = (g.error)();
            if prior != 0 {
                return Err(format!("GL error before readback 0x{prior:04x}"));
            }
            // Reading a 1:1 FBO alone cannot detect nearest-neighbor aliasing
            // introduced later by the host when scaling a returned texture.
            const TEXTURE_BINDING_2D: u32 = 0x8069;
            const MIN_FILTER: u32 = 0x2801;
            const MAG_FILTER: u32 = 0x2800;
            const LINEAR: i32 = 0x2601;
            let (mut bound, mut min, mut mag) = (0, 0, 0);
            (g.get_int)(TEXTURE_BINDING_2D, &mut bound);
            (g.bind_texture)(TEXTURE_2D, texture);
            (g.texture_param)(TEXTURE_2D, MIN_FILTER, &mut min);
            (g.texture_param)(TEXTURE_2D, MAG_FILTER, &mut mag);
            (g.bind_texture)(TEXTURE_2D, bound as u32);
            if min != LINEAR || mag != LINEAR {
                return Err(format!(
                    "actor output filters differ: min={min:#x} mag={mag:#x}"
                ));
            }
            let (mut old, mut alignment) = (0, 0);
            (g.get_int)(BINDING, &mut old);
            (g.get_int)(PACK_ALIGNMENT, &mut alignment);
            (g.bind)(FBO, self.fbo);
            (g.attach)(FBO, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0);
            let status = (g.status)(FBO);
            if status == COMPLETE {
                (g.store)(PACK_ALIGNMENT, 1);
                (g.read)(
                    0,
                    0,
                    w as i32,
                    h as i32,
                    RGBA,
                    BYTE,
                    bytes.as_mut_ptr().cast(),
                );
                (g.store)(PACK_ALIGNMENT, alignment);
            }
            (g.attach)(FBO, COLOR_ATTACHMENT0, TEXTURE_2D, 0, 0);
            (g.bind)(FBO, old as u32);
            let error = (g.error)();
            if status != COMPLETE || error != 0 {
                return Err(format!(
                    "observer FBO status 0x{status:04x}, readback GL 0x{error:04x}"
                ));
            }
        }
        for row in 0..h as usize / 2 {
            let (upper, lower) = bytes.split_at_mut((h as usize - 1 - row) * stride);
            upper[row * stride..][..stride].swap_with_slice(&mut lower[..stride]);
        }
        Ok(())
    }
}
impl Drop for Offscreen {
    fn drop(&mut self) {
        // SAFETY: no Device, Renderer or borrowed frame survives this guard.
        unsafe {
            let e = &self.egl;
            if !self.context.is_null() {
                if (e.current)() == self.context {
                    if self.fbo != 0 {
                        (self.gl.delete)(1, &self.fbo);
                    }
                    (e.bind)(self.display, null_mut(), null_mut(), null_mut());
                }
                (e.destroy_ctx)(self.display, self.context);
            }
            if !self.surface.is_null() {
                (e.destroy_surface)(self.display, self.surface);
            }
            (e.terminate)(self.display);
            (e.release)();
        }
    }
}
