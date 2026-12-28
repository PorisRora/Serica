// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit player render() draws on the calling thread's current color target.
//! The normal layer texture is borrowed by the host. It must never double as
//! scratch for this operation.
use super::*;

const FLAGS: [u32; 8] = [
    gl::BLEND,
    gl::SCISSOR_TEST,
    gl::CULL_FACE,
    gl::DEPTH_TEST,
    gl::STENCIL_TEST,
    gl::DITHER,
    gl::SAMPLE_ALPHA_TO_COVERAGE,
    gl::SAMPLE_COVERAGE,
];
const STORES: [u32; 6] = [
    gl::UNPACK_ROW_LENGTH,
    gl::UNPACK_SKIP_ROWS,
    gl::UNPACK_SKIP_PIXELS,
    gl::PACK_ROW_LENGTH,
    gl::PACK_SKIP_ROWS,
    gl::PACK_SKIP_PIXELS,
];
type VertexPointer = unsafe extern "system" fn(u32, i32, u32, u8, i32, *const c_void);

struct LegacyAttribute {
    enabled: bool,
    buffer: Option<Buffer>,
    components: i32,
    ty: u32,
    normalized: u8,
    stride: i32,
    offset: *const c_void,
}
struct Legacy {
    element: Option<Buffer>,
    attrs: [LegacyAttribute; 3],
    pointer: VertexPointer,
}
impl Legacy {
    // ES2 supports client arrays, whose addresses cannot be stored as i32 offsets.
    unsafe fn capture(dev: &Device) -> Result<Self> {
        type Query = unsafe extern "system" fn(u32, u32, *mut i32);
        type Address = unsafe extern "system" fn(u32, u32, *mut *const c_void);
        let lib = &dev._libraries[1];
        let fail = |_| Error::Unsupported("ES2 vertex array bindings");
        let get = *lib.get::<Query>(b"glGetVertexAttribiv\0").map_err(fail)?;
        let at = *lib
            .get::<Address>(b"glGetVertexAttribPointerv\0")
            .map_err(fail)?;
        let pointer = *lib
            .get::<VertexPointer>(b"glVertexAttribPointer\0")
            .map_err(fail)?;
        let attrs = std::array::from_fn(|ix| {
            let ix = ix as u32;
            let read = |name| {
                let mut v = 0;
                get(ix, name, &mut v);
                v
            };
            let mut offset = std::ptr::null();
            at(ix, gl::VERTEX_ATTRIB_ARRAY_POINTER, &mut offset);
            LegacyAttribute {
                enabled: read(gl::VERTEX_ATTRIB_ARRAY_ENABLED) != 0,
                buffer: std::num::NonZeroU32::new(
                    read(gl::VERTEX_ATTRIB_ARRAY_BUFFER_BINDING) as u32
                )
                .map(Buffer),
                components: read(gl::VERTEX_ATTRIB_ARRAY_SIZE),
                ty: read(gl::VERTEX_ATTRIB_ARRAY_TYPE) as u32,
                normalized: read(gl::VERTEX_ATTRIB_ARRAY_NORMALIZED) as u8,
                stride: read(gl::VERTEX_ATTRIB_ARRAY_STRIDE),
                offset,
            }
        });
        Ok(Self {
            element: dev
                .gl
                .get_parameter_buffer(gl::ELEMENT_ARRAY_BUFFER_BINDING),
            attrs,
            pointer,
        })
    }
    unsafe fn restore(&self, g: &gl::Context) {
        g.bind_buffer(gl::ELEMENT_ARRAY_BUFFER, self.element);
        for (i, a) in self.attrs.iter().enumerate() {
            g.bind_buffer(gl::ARRAY_BUFFER, a.buffer);
            (self.pointer)(
                i as u32,
                a.components,
                a.ty,
                a.normalized,
                a.stride,
                a.offset,
            );
            if a.enabled {
                g.enable_vertex_attrib_array(i as u32)
            } else {
                g.disable_vertex_attrib_array(i as u32)
            }
        }
    }
}

struct Separate {
    array: Option<gl::NativeVertexArray>,
    scratch: gl::NativeVertexArray,
    read: Option<Fbo>,
    selection: Option<u32>,
    samplers: [Option<gl::NativeSampler>; 6],
    pack: Option<Buffer>,
    unpack: Option<Buffer>,
    store: [i32; 6],
    discard: bool,
}
enum Arrays {
    Separate(Separate),
    Legacy(Legacy),
}
struct State<'a> {
    g: &'a gl::Context,
    viewport: [i32; 4],
    draw: Option<Fbo>,
    program: Option<Program>,
    buffer: Option<Buffer>,
    arrays: Arrays,
    attrib: [[f32; 4]; 2],
    active: u32,
    textures: [Option<Tex>; 6],
    clear: [f32; 4],
    channels: [bool; 4],
    flags: [bool; 8],
    pack: i32,
    unpack: i32,
}
fn flag(g: &gl::Context, cap: u32, enabled: bool) {
    unsafe {
        if enabled {
            g.enable(cap)
        } else {
            g.disable(cap)
        }
    }
}
impl<'a> State<'a> {
    unsafe fn capture(dev: &'a Device, viewport: [i32; 4]) -> Result<Self> {
        let g = &dev.gl;
        let draw = g.get_parameter_framebuffer(gl::FRAMEBUFFER_BINDING);
        if draw.is_none() {
            type Surface = unsafe extern "C" fn(i32) -> *mut c_void;
            let surface = *dev._libraries[0]
                .get::<Surface>(b"eglGetCurrentSurface\0")
                .map_err(|_| Error::Unsupported("EGL current surface"))?;
            let color = surface(0x3059); // EGL_DRAW
            if color.is_null() || color != surface(0x305a) {
                return Err(Error::Unsupported(
                    "distinct or missing default EGL surfaces",
                ));
            }
        }
        if g.check_framebuffer_status(gl::FRAMEBUFFER) != gl::FRAMEBUFFER_COMPLETE {
            return Err(Error::Invalid("incomplete current framebuffer"));
        }
        if g.get_parameter_i32(gl::SAMPLE_BUFFERS) != 0 {
            return Err(Error::Unsupported("multisampled current target"));
        }
        let active = g.get_parameter_i32(gl::ACTIVE_TEXTURE) as u32;
        let arrays = if g.version().major >= 3 {
            let expected = if draw.is_some() {
                gl::COLOR_ATTACHMENT0
            } else {
                gl::BACK
            };
            if g.get_parameter_i32(gl::DRAW_BUFFER0) as u32 != expected
                || (1..g.get_parameter_i32(gl::MAX_DRAW_BUFFERS) as u32)
                    .any(|i| g.get_parameter_i32(gl::DRAW_BUFFER0 + i) != 0)
            {
                return Err(Error::Unsupported("render requires a single draw color"));
            }
            let scratch = gpu(g.create_vertex_array())?;
            Arrays::Separate(Separate {
                array: g.get_parameter_vertex_array(gl::VERTEX_ARRAY_BINDING),
                scratch,
                read: g.get_parameter_framebuffer(gl::READ_FRAMEBUFFER_BINDING),
                selection: None,
                pack: g.get_parameter_buffer(gl::PIXEL_PACK_BUFFER_BINDING),
                unpack: g.get_parameter_buffer(gl::PIXEL_UNPACK_BUFFER_BINDING),
                store: STORES.map(|k| g.get_parameter_i32(k)),
                discard: g.is_enabled(gl::RASTERIZER_DISCARD),
                samplers: std::array::from_fn(|i| {
                    g.active_texture(gl::TEXTURE0 + i as u32);
                    g.get_parameter_sampler(gl::SAMPLER_BINDING)
                }),
            })
        } else {
            Arrays::Legacy(Legacy::capture(dev)?)
        };
        let textures = std::array::from_fn(|i| {
            g.active_texture(gl::TEXTURE0 + i as u32);
            g.get_parameter_texture(gl::TEXTURE_BINDING_2D)
        });
        g.active_texture(active);
        let mut clear = [0.; 4];
        g.get_parameter_f32_slice(gl::COLOR_CLEAR_VALUE, &mut clear);
        let mut attrib = [[0.; 4]; 2];
        for (i, a) in attrib.iter_mut().enumerate() {
            g.get_vertex_attrib_parameter_f32_slice(i as u32 + 1, gl::CURRENT_VERTEX_ATTRIB, a);
        }
        let mut saved = Self {
            g,
            viewport,
            draw,
            arrays,
            clear,
            active,
            textures,
            attrib,
            program: g.get_parameter_program(gl::CURRENT_PROGRAM),
            buffer: g.get_parameter_buffer(gl::ARRAY_BUFFER_BINDING),
            channels: g.get_parameter_bool_array(gl::COLOR_WRITEMASK),
            flags: FLAGS.map(|k| g.is_enabled(k)),
            pack: g.get_parameter_i32(gl::PACK_ALIGNMENT),
            unpack: g.get_parameter_i32(gl::UNPACK_ALIGNMENT),
        };
        check(g, "capture current target")?;
        if let Arrays::Separate(v) = &mut saved.arrays {
            // READ_BUFFER belongs to the FBO, not the context. Save the selector
            // on the draw FBO even when another FBO was bound for reading.
            g.bind_framebuffer(gl::READ_FRAMEBUFFER, draw);
            v.selection = Some(g.get_parameter_i32(gl::READ_BUFFER) as u32);
            g.read_buffer(if draw.is_some() {
                gl::COLOR_ATTACHMENT0
            } else {
                gl::BACK
            });
            check(g, "select current color")?;
        }
        Ok(saved)
    }
    fn array(&self) -> Option<gl::NativeVertexArray> {
        match &self.arrays {
            Arrays::Separate(v) => Some(v.scratch),
            Arrays::Legacy(_) => None,
        }
    }
    unsafe fn destination(&self) {
        let g = self.g;
        g.bind_framebuffer(gl::FRAMEBUFFER, self.draw);
        let [x, y, w, h] = self.viewport;
        g.viewport(x, y, w, h);
        let [r, green, b, a] = self.channels;
        g.color_mask(r, green, b, a);
        // Nothing in the mesh pass changes the scissor rectangle.
        flag(g, gl::SCISSOR_TEST, self.flags[1]);
    }
}
impl Drop for State<'_> {
    fn drop(&mut self) {
        unsafe {
            let g = self.g;
            self.destination();
            if let Arrays::Separate(v) = &self.arrays {
                if let Some(selection) = v.selection {
                    g.read_buffer(selection);
                }
                g.bind_framebuffer(gl::READ_FRAMEBUFFER, v.read);
                g.bind_vertex_array(v.array);
                g.delete_vertex_array(v.scratch);
                g.bind_buffer(gl::PIXEL_PACK_BUFFER, v.pack);
                g.bind_buffer(gl::PIXEL_UNPACK_BUFFER, v.unpack);
                for (k, value) in STORES.into_iter().zip(v.store) {
                    g.pixel_store_i32(k, value);
                }
                for (i, sampler) in v.samplers.iter().enumerate() {
                    g.bind_sampler(i as u32, *sampler);
                }
                flag(g, gl::RASTERIZER_DISCARD, v.discard);
            } else if let Arrays::Legacy(v) = &self.arrays {
                v.restore(g);
            }
            for (i, a) in self.attrib.iter().enumerate() {
                g.vertex_attrib_4_f32(i as u32 + 1, a[0], a[1], a[2], a[3]);
            }
            g.bind_buffer(gl::ARRAY_BUFFER, self.buffer);
            g.use_program(self.program);
            g.pixel_store_i32(gl::UNPACK_ALIGNMENT, self.unpack);
            g.pixel_store_i32(gl::PACK_ALIGNMENT, self.pack);
            for (i, binding) in self.textures.iter().enumerate() {
                g.active_texture(gl::TEXTURE0 + i as u32);
                g.bind_texture(gl::TEXTURE_2D, *binding);
            }
            g.active_texture(self.active);
            let [r, green, b, a] = self.clear;
            g.clear_color(r, green, b, a);
            for (cap, on) in FLAGS.into_iter().zip(self.flags) {
                flag(g, cap, on);
            }
        }
    }
}

pub(super) struct Manual {
    copy: Program,
    targets: Targets,
}
impl Manual {
    pub(super) unsafe fn purge(&mut self, g: &gl::Context) {
        self.targets.purge(g);
        g.delete_program(self.copy);
    }
}
impl Renderer {
    unsafe fn paint_current(
        &mut self,
        scene: &Frame<'_>,
        saved: &State,
        copy: Program,
    ) -> Result<()> {
        let g = saved.g;
        let [x, y, w, h] = saved.viewport;
        let fast = self.prepare_mesh(scene);
        let dest = self.output.next(g, scene, fast)?;
        g.bind_framebuffer(gl::FRAMEBUFFER, saved.draw);
        if fast {
            g.active_texture(gl::TEXTURE0);
            g.bind_texture(gl::TEXTURE_2D, Some(dest));
            g.copy_tex_sub_image_2d(gl::TEXTURE_2D, 0, 0, 0, x, y, w, h);
            check(g, "seed actor color")?;
            self.mesh_pass(scene, dest, w, h, None)?;
        } else {
            self.cpu_pass(scene, dest, Some([x, y]))?;
        }
        // Until now all writes targeted private storage. Publish once, respecting
        // the original channel mask, scissor and viewport, without swapping.
        saved.destination();
        g.use_program(Some(copy));
        g.active_texture(gl::TEXTURE0);
        g.bind_texture(gl::TEXTURE_2D, Some(dest));
        g.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
        g.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as i32);
        g.bind_buffer(gl::ARRAY_BUFFER, Some(self.vbo));
        let xy = [-1.0f32, -1., 3., -1., -1., 3.];
        let vertices =
            std::slice::from_raw_parts(xy.as_ptr().cast::<u8>(), std::mem::size_of_val(&xy));
        g.buffer_data_u8_slice(gl::ARRAY_BUFFER, vertices, gl::STREAM_DRAW);
        g.enable_vertex_attrib_array(0);
        g.disable_vertex_attrib_array(1);
        g.disable_vertex_attrib_array(2);
        g.vertex_attrib_pointer_f32(0, 2, gl::FLOAT, false, 0, 0);
        check(g, "prepare current color copy")?;
        g.draw_arrays(gl::TRIANGLES, 0, 3);
        check(g, "publish current actor")?;
        self.stats.frames += 1;
        self.stats.cpu_frames += u64::from(!fast);
        self.stats.draw_calls += 1;
        self.stats.triangles += 1;
        Ok(())
    }
}
pub(crate) unsafe fn render_current(
    dev: &Rc<Device>,
    actor: &mut crate::Actor,
    renderer: &mut Option<Renderer>,
) -> Result<()> {
    if !dev.is_current() {
        return Err(Error::Invalid("wrong current actor context"));
    }
    let g = &dev.gl;
    let mut vp = [0; 4];
    g.get_parameter_i32_slice(gl::VIEWPORT, &mut vp);
    let [x, y, w, h] = vp;
    if w == 0 || h == 0 {
        return Ok(());
    }
    if !(1..=8192).contains(&w)
        || !(1..=8192).contains(&h)
        || x.checked_add(w).is_none()
        || y.checked_add(h).is_none()
    {
        return Err(Error::Limit("current actor viewport"));
    }
    if g.is_enabled(gl::SCISSOR_TEST) {
        let mut clip = [0; 4];
        g.get_parameter_i32_slice(gl::SCISSOR_BOX, &mut clip);
        let [l, b, dx, dy] = clip;
        if dx <= 0
            || dy <= 0
            || l >= x + w
            || b >= y + h
            || l.saturating_add(dx) <= x
            || b.saturating_add(dy) <= y
        {
            return Ok(());
        }
    }
    let Some(frame) = actor.frame(w as u32, h as u32)? else {
        return Ok(());
    };
    if frame.ops.is_empty() {
        return Ok(());
    }
    let saved = State::capture(dev, vp)?;
    if !renderer.as_ref().is_some_and(|gpu| gpu.current()) {
        *renderer = Some(Renderer::with_array(dev.clone(), saved.array())?);
    }
    let gpu = renderer
        .as_mut()
        .ok_or(Error::Invalid("missing actor renderer"))?;
    state(g, saved.array());
    let mut extra = match gpu.manual.take() {
        Some(extra) => extra,
        None => Box::new(Manual {
            copy: compile(g, ProgramPath::Copy)?.0,
            targets: Targets::new(),
        }),
    };
    std::mem::swap(&mut gpu.output, &mut extra.targets);
    let result = gpu.paint_current(&frame, &saved, extra.copy);
    std::mem::swap(&mut gpu.output, &mut extra.targets);
    gpu.manual = Some(extra);
    drop(saved);
    result?;
    check(g, "restore current target bindings")
}
