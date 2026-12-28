// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the public ABI with a deliberately non-default caller state.
use super::*;
use glow::{self as gl, HasContext};
#[allow(dead_code)]
#[path = "gles_cases.rs"]
mod cases;
#[allow(dead_code)]
#[path = "gles_egl.rs"]
mod egl;

const W: i32 = cases::WIDTH as i32;
const H: i32 = cases::HEIGHT as i32;
const X: i32 = 7;
const Y: i32 = 9;

unsafe fn pixels(g: &gl::Context) -> Vec<u8> {
    let mut out = vec![0u8; ((W + 2 * X) * (H + Y * 2) * 4) as usize];
    g.read_pixels(
        0,
        0,
        W + 2 * X,
        H + 2 * Y,
        gl::RGBA,
        gl::UNSIGNED_BYTE,
        gl::PixelPackData::Slice(Some(&mut out)),
    );
    assert_eq!(g.get_error(), gl::NO_ERROR);
    out
}
unsafe fn install(g: &gl::Context, slot: u32, color: [u8; 4]) -> gl::NativeTexture {
    let texture = g.create_texture().unwrap();
    g.bind_texture(gl::TEXTURE_2D, Some(texture));
    g.tex_parameter_i32(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
    let data = color.repeat(((W + 2 * X) * (H + Y * 2)) as usize);
    g.tex_image_2d(
        gl::TEXTURE_2D,
        0,
        gl::RGBA as i32,
        W + 2 * X,
        H + 2 * Y,
        0,
        gl::RGBA,
        gl::UNSIGNED_BYTE,
        gl::PixelUnpackData::Slice(Some(&data)),
    );
    g.framebuffer_texture_2d(
        gl::FRAMEBUFFER,
        gl::COLOR_ATTACHMENT0 + slot,
        gl::TEXTURE_2D,
        Some(texture),
        0,
    );
    texture
}
unsafe fn actor(case: cases::Case) -> Id {
    let mut a = Actor::new(cases::model(case)).unwrap();
    cases::synthetic_step(a.player_mut(), 0).unwrap();
    let mut id = 0;
    assert_eq!(
        entry(|reg| {
            id = reg.insert(a)?;
            Ok(OK)
        }),
        OK
    );
    id
}
unsafe fn invoke(id: Id) -> i32 {
    (API.call)(id, Span::new(b"render"), std::ptr::null(), 0, Sink::IGNORE)
}
fn snapshot(id: Id) -> Vec<u8> {
    REGISTRY.with(|r| {
        r.borrow_mut()
            .live(id)
            .ok()
            .unwrap()
            .actor
            .player()
            .capture()
            .unwrap()
    })
}
unsafe fn compare(g: &gl::Context, case: cases::Case) {
    let es3 = g.version().major >= 3;
    let draw = g.create_framebuffer().unwrap();
    g.bind_framebuffer(gl::FRAMEBUFFER, Some(draw));
    let back = [53, 89, 124, 214];
    let first = install(g, 0, back);
    let side = es3.then(|| install(g, 1, [33, 10, 21, 255]));
    let id = actor(case);
    let initial = snapshot(id);
    let mut a = Actor::new(cases::model(case)).unwrap();
    cases::synthetic_step(a.player_mut(), 0).unwrap();
    let frame = a.frame(W as u32, H as u32).unwrap().unwrap();
    let mut rgba = back.repeat((W * H) as usize);
    crate::render::render_pixels(&frame, &mut rgba, W as usize * 4, false).unwrap();
    let before = pixels(g);
    g.enable(gl::SCISSOR_TEST);
    g.scissor(X + 1, Y + 2, W / 2, H - 3);
    g.color_mask(true, true, false, true);
    g.viewport(X, Y, W, H);
    g.active_texture(gl::TEXTURE3);
    g.bind_texture(gl::TEXTURE_2D, Some(first));
    g.enable(gl::BLEND);
    g.enable(gl::CULL_FACE);
    g.pixel_store_i32(gl::UNPACK_ALIGNMENT, 8);
    let prior = g.create_buffer().unwrap();
    g.bind_buffer(gl::ARRAY_BUFFER, Some(prior));
    let array = es3.then(|| g.create_vertex_array().unwrap());
    if es3 {
        g.bind_vertex_array(array);
        g.read_buffer(gl::COLOR_ATTACHMENT1);
        g.bind_framebuffer(gl::READ_FRAMEBUFFER, None);
    }
    g.enable_vertex_attrib_array(0);
    g.vertex_attrib_pointer_f32(0, 3, gl::FLOAT, false, 16, 4);
    assert_eq!(g.get_error(), gl::NO_ERROR);
    let z = invoke(id);
    assert_eq!(
        z,
        OK,
        "{} failed: {:?}",
        case.name(),
        REASON.with(|s| s.get())
    );
    assert_eq!(snapshot(id), initial, "render advanced the player");
    let mut vp = [0; 4];
    g.get_parameter_i32_slice(gl::VIEWPORT, &mut vp);
    assert_eq!(vp, [X, Y, W, H]);
    assert_eq!(
        g.get_parameter_framebuffer(gl::FRAMEBUFFER_BINDING),
        Some(draw)
    );
    assert!(
        g.is_enabled(gl::BLEND) && g.is_enabled(gl::SCISSOR_TEST) && g.is_enabled(gl::CULL_FACE)
    );
    assert_eq!(
        g.get_parameter_bool_array::<4>(gl::COLOR_WRITEMASK),
        [true, true, false, true]
    );
    assert_eq!(g.get_parameter_i32(gl::ACTIVE_TEXTURE) as u32, gl::TEXTURE3);
    assert_eq!(g.get_parameter_texture(gl::TEXTURE_BINDING_2D), Some(first));
    assert_eq!(
        g.get_parameter_buffer(gl::ARRAY_BUFFER_BINDING),
        Some(prior)
    );
    let mut stride = [0.];
    g.get_vertex_attrib_parameter_f32_slice(0, gl::VERTEX_ATTRIB_ARRAY_STRIDE, &mut stride);
    assert_eq!(stride, [16.]);
    assert_eq!(g.get_parameter_i32(gl::UNPACK_ALIGNMENT), 8);
    if es3 {
        assert_eq!(
            g.get_parameter_vertex_array(gl::VERTEX_ARRAY_BINDING),
            array
        );
        assert_eq!(
            g.get_parameter_framebuffer(gl::READ_FRAMEBUFFER_BINDING),
            None
        );
        g.bind_framebuffer(gl::READ_FRAMEBUFFER, Some(draw));
        assert_eq!(
            g.get_parameter_i32(gl::READ_BUFFER) as u32,
            gl::COLOR_ATTACHMENT1
        );
        assert!(pixels(g)
            .as_chunks::<4>()
            .0
            .iter()
            .all(|v| *v == [33, 10, 21, 255]));
        g.read_buffer(gl::COLOR_ATTACHMENT0);
    }
    let current = pixels(g);
    let mut changed = 0;
    let mut error = 0u64;
    let mut extent = 0;
    for y in 0..H + Y * 2 {
        for x in 0..W + X * 2 {
            let i = ((y * (W + X * 2) + x) * 4) as usize;
            if (X + 1..X + 1 + W / 2).contains(&x) && (Y + 2..Y + H - 1).contains(&y) {
                let j = (((H - 1 - (y - Y)) * W + x - X) * 4) as usize;
                for k in [0, 1, 3] {
                    error += current[i + k].abs_diff(rgba[j + k]) as u64;
                    extent += 1;
                }
                assert_eq!(current[i + 2], back[2]);
                changed += usize::from(current[i..i + 4] != before[i..i + 4]);
            } else {
                assert_eq!(&current[i..i + 4], &before[i..i + 4]);
            }
        }
    }
    assert!(changed > 32, "{} empty", case.name());
    assert!(
        error as f64 / (extent as f64) < 1.0,
        "{} MAE {}",
        case.name(),
        error as f64 / extent as f64
    );
    if es3 {
        g.draw_buffers(&[gl::COLOR_ATTACHMENT0, gl::COLOR_ATTACHMENT1]);
        assert_eq!(invoke(id), UNSUPPORTED);
        assert_eq!(pixels(g), current);
        g.draw_buffers(&[gl::COLOR_ATTACHMENT0]);
        g.read_buffer(gl::NONE);
        assert_eq!(invoke(id), OK);
        assert_eq!(g.get_parameter_i32(gl::READ_BUFFER), 0);
        g.read_buffer(gl::COLOR_ATTACHMENT0);
    }
    let rendered = pixels(g);
    assert_eq!(
        (API.call)(id, Span::new(b"hide"), std::ptr::null(), 0, Sink::IGNORE),
        OK
    );
    assert_eq!(invoke(id), OK);
    assert_eq!(pixels(g), rendered);
    assert_eq!((API.drop_handle)(id), OK);
    assert_eq!(invoke(id), HANDLE);
    g.color_mask(true, true, true, true);
    g.pixel_store_i32(gl::UNPACK_ALIGNMENT, 4);
    g.disable(gl::SCISSOR_TEST);
    g.disable(gl::BLEND);
    g.disable(gl::CULL_FACE);
    g.disable_vertex_attrib_array(0);
    if let Some(v) = array {
        g.bind_vertex_array(None);
        g.delete_vertex_array(v);
    }
    g.delete_buffer(prior);
    g.bind_framebuffer(gl::FRAMEBUFFER, None);
    g.delete_framebuffer(draw);
    if let Some(t) = side {
        g.delete_texture(t);
    }
    g.delete_texture(first);
    assert_eq!(g.get_error(), gl::NO_ERROR);
}

#[test]
fn selected_color_untouched_state_and_no_time_advance() {
    assert_ne!(API.header.features & CAP_RENDER_CURRENT, 0);
    unsafe {
        let _ctx = egl::Offscreen::open(None).expect("GLES pbuffer");
        let lib = libloading::Library::new("libGLESv2.so.2").unwrap();
        let g = gl::Context::from_loader_function_cstr(|s| {
            lib.get::<*const std::ffi::c_void>(s.to_bytes_with_nul())
                .map(|v| *v)
                .unwrap_or_else(|_| std::ptr::null())
        });
        eprintln!("explicit render context {:?}", g.version());
        for case in [
            cases::Case::Edges,
            cases::Case::Stencil,
            cases::Case::Gradient,
        ] {
            compare(&g, case);
        }
    }
}

#[test]
fn absent_context_and_unexpected_arguments_do_not_advance() {
    unsafe {
        let id = actor(cases::Case::Edges);
        let initial = snapshot(id);
        assert_eq!(invoke(id), INVALID);
        assert_eq!(
            call(id, Span::new(b"render"), &Arg::NIL, 1, Sink::IGNORE),
            INVALID
        );
        assert_eq!(initial, snapshot(id));
        assert_eq!(drop_handle(id), OK);
    }
}

#[test]
fn gles_preserves_separate_read_framebuffer() {
    unsafe {
        let _ctx = egl::Offscreen::open(None).expect("GLES pbuffer");
        let lib = libloading::Library::new("libGLESv2.so.2").unwrap();
        let g = gl::Context::from_loader_function_cstr(|s| {
            lib.get::<*const std::ffi::c_void>(s.to_bytes_with_nul())
                .map(|v| *v)
                .unwrap_or_else(|_| std::ptr::null())
        });
        if g.version().major < 3 {
            return;
        }
        let draw = g.create_framebuffer().unwrap();
        g.bind_framebuffer(gl::FRAMEBUFFER, Some(draw));
        let bg = install(&g, 0, [33, 10, 21, 255]);
        g.bind_framebuffer(gl::READ_FRAMEBUFFER, None);
        g.viewport(X, Y, W, H);
        let id = actor(cases::Case::Edges);
        let mut texture = 0;
        assert_eq!(
            g.get_parameter_framebuffer(gl::READ_FRAMEBUFFER_BINDING),
            None
        );
        assert_eq!((API.gles)(id, W as u32, H as u32, &mut texture), OK);
        assert_ne!(texture, 0);
        let got_read = g.get_parameter_framebuffer(gl::READ_FRAMEBUFFER_BINDING);
        let got_draw = g.get_parameter_framebuffer(gl::DRAW_FRAMEBUFFER_BINDING);
        let mut viewport = [0; 4];
        g.get_parameter_i32_slice(gl::VIEWPORT, &mut viewport);
        assert_eq!((API.drop_handle)(id), OK);
        g.bind_framebuffer(gl::FRAMEBUFFER, None);
        g.delete_framebuffer(draw);
        g.delete_texture(bg);
        assert_eq!(g.get_error(), gl::NO_ERROR);
        assert_eq!(viewport, [X, Y, W, H]);
        assert_eq!(got_draw, Some(draw));
        assert_eq!(got_read, None, "gles() lost the independent read binding");
    }
}

#[test]
fn render_current_one_fallback_counts_once() {
    unsafe {
        let _ctx = egl::Offscreen::open(None).expect("GLES pbuffer");
        let lib = libloading::Library::new("libGLESv2.so.2").unwrap();
        let g = gl::Context::from_loader_function_cstr(|s| {
            lib.get::<*const std::ffi::c_void>(s.to_bytes_with_nul())
                .map(|v| *v)
                .unwrap_or_else(|_| std::ptr::null())
        });
        let draw = g.create_framebuffer().unwrap();
        g.bind_framebuffer(gl::FRAMEBUFFER, Some(draw));
        let bg = install(&g, 0, [53, 89, 124, 214]);
        g.viewport(X, Y, W, H);
        let id = actor(cases::Case::Gradient);
        let mut stats = Counters::default();
        assert_eq!(invoke(id), OK);
        assert_eq!((API.counters)(id, &mut stats), OK);
        let mut texture = 0;
        assert_eq!((API.gles)(id, W as u32, H as u32, &mut texture), OK);
        let mut both = Counters::default();
        assert_eq!((API.counters)(id, &mut both), OK);
        assert_eq!((API.drop_handle)(id), OK);
        g.bind_framebuffer(gl::FRAMEBUFFER, None);
        g.delete_framebuffer(draw);
        g.delete_texture(bg);
        assert_eq!(g.get_error(), gl::NO_ERROR);
        assert_eq!((both.frames, both.cpu_frames), (2, 2));
        assert_eq!(stats.frames, 1);
        assert_eq!(stats.cpu_frames, 1, "one software frame was counted twice");
    }
}

#[test]
fn host_checkpoint_restores_log_and_rejects_invalid_input() {
    unsafe extern "C" fn copy(ctx: *mut std::ffi::c_void, arg: Arg) {
        if arg.tag == BYTES && !arg.span.data.is_null() {
            let bytes = std::slice::from_raw_parts(arg.span.data, arg.span.len);
            (*ctx.cast::<Vec<u8>>()).extend_from_slice(bytes);
        }
    }
    unsafe {
        let id = actor(cases::Case::Edges);
        let mut bytes = Vec::<u8>::new();
        let sink = Sink {
            ctx: std::ptr::from_mut(&mut bytes).cast(),
            emit: Some(copy),
        };
        let checkpoint = Span::new(b"@checkpoint");
        let rollback = Span::new(b"@rollback");
        let cmd = Span::new(b"startRecordAPILog");
        assert_ne!(API.header.features & CAP_CHECKPOINT, 0);
        assert_eq!((API.call)(id, cmd, std::ptr::null(), 0, Sink::IGNORE), OK);
        assert_eq!((API.call)(id, checkpoint, std::ptr::null(), 0, sink), OK);
        assert!(!bytes.is_empty());
        assert_eq!((API.progress)(id, 1.), OK);
        let later = snapshot(id);
        assert_eq!(
            (API.call)(id, rollback, &Arg::NIL, 1, Sink::IGNORE),
            INVALID
        );
        assert_eq!(later, snapshot(id));
        assert_eq!(
            (API.call)(id, rollback, &Arg::bytes(&bytes), 1, Sink::IGNORE),
            OK
        );
        let before = std::mem::take(&mut bytes);
        let out = Sink {
            ctx: std::ptr::from_mut(&mut bytes).cast(),
            emit: Some(copy),
        };
        assert_eq!((API.call)(id, checkpoint, std::ptr::null(), 0, out), OK);
        assert_eq!(before, bytes);
        assert_eq!((API.drop_handle)(id), OK);
    }
}
