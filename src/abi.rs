// SPDX-License-Identifier: GPL-3.0-or-later
//! Fixed-width C ABI. All pointer conversion and panic containment lives here.
//! Clients never own pointers into a player's heap.
use crate::{motion::AtlasStorage, player::read_group_with_options, Actor, Error, Model, Value};
use serica_abi::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

struct Live {
    actor: Actor,
    #[cfg(feature = "gles")]
    gpu: Option<crate::gles::Renderer>,
}
impl Live {
    fn new(actor: Actor) -> Self {
        Self {
            actor,
            #[cfg(feature = "gles")]
            gpu: None,
        }
    }
}
#[derive(Default)]
struct Registry {
    models: HashMap<Id, Arc<Model>>,
    actors: HashMap<Id, Live>,
    #[cfg(feature = "gles")]
    device: std::rc::Weak<crate::gles::Device>,
    // Only the first import for a context may reserve a pipeline, never a
    // texture or a player. Taken by actor(), or retired with its model.
    #[cfg(feature = "gles")]
    prepared: Option<(Id, crate::gles::Renderer)>,
}
thread_local! {
    static REGISTRY:RefCell<Registry>=RefCell::new(Registry::default());
    static REASON:Cell<&'static str>=const{Cell::new("")};
}
static NEXT: AtomicU64 = AtomicU64::new(1);
struct Failure(i32, &'static str);
type R<T> = std::result::Result<T, Failure>;
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        match e {
            Error::Unsupported(s) => Self(UNSUPPORTED, s),
            Error::Limit(s) => Self(LIMIT, s),
            Error::Invalid(s) => Self(INVALID, s),
        }
    }
}
const NO_ACTOR: Failure = Failure(HANDLE, "missing actor on this thread");
fn next() -> R<u64> {
    NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |x| x.checked_add(1))
        .map_err(|_| Failure(LIMIT, "handle space"))
}
impl Registry {
    fn live(&mut self, id: Id) -> R<&mut Live> {
        self.actors.get_mut(&id).ok_or(NO_ACTOR)
    }
    fn insert(&mut self, actor: Actor) -> R<Id> {
        if self.actors.len() >= 1024 {
            return Err(Failure(LIMIT, "active actors"));
        }
        let id = next()?;
        self.actors.insert(id, Live::new(actor));
        Ok(id)
    }
}
fn entry(f: impl FnOnce(&mut Registry) -> R<i32>) -> i32 {
    let r = catch_unwind(AssertUnwindSafe(|| {
        REGISTRY
            .try_with(|r| {
                let mut r = r
                    .try_borrow_mut()
                    .map_err(|_| Failure(BUSY, "reentrant call"))?;
                f(&mut r)
            })
            .unwrap_or(Err(Failure(BUSY, "owner thread exiting")))
    }))
    .unwrap_or(Err(Failure(PANIC, "provider panic")));
    let (status, msg) = match r {
        Ok(n) => (n, ""),
        Err(Failure(n, msg)) => (n, msg),
    };
    let _ = REASON.try_with(|v| v.set(msg));
    status
}
unsafe extern "C" fn last_error() -> Span {
    REASON
        .try_with(|v| Span::new(v.get().as_bytes()))
        .unwrap_or(Span::EMPTY)
}
// SAFETY for helpers below: the caller supplies aligned, live ranges for
// this call. No borrowed slice, output or callback survives entry().
unsafe fn slice<'a, T>(data: *const T, n: usize, cap: usize) -> R<&'a [T]> {
    if n == 0 {
        return Ok(&[]);
    }
    if n > cap {
        return Err(Failure(LIMIT, "input length"));
    }
    if data.is_null() || !data.is_aligned() {
        return Err(Failure(INVALID, "missing or misaligned range"));
    }
    Ok(std::slice::from_raw_parts(data, n))
}
unsafe fn text<'a>(input: Span, cap: usize) -> R<&'a str> {
    std::str::from_utf8(slice(input.data, input.len, cap)?)
        .map_err(|_| Failure(INVALID, "non-UTF-8 text"))
}
unsafe fn output<'a, T>(out: *mut T) -> R<&'a mut std::mem::MaybeUninit<T>> {
    if out.is_null() || !out.is_aligned() {
        return Err(Failure(INVALID, "invalid output"));
    }
    Ok(&mut *out.cast::<std::mem::MaybeUninit<T>>())
}
#[cfg(feature = "gles")]
fn overlap_import<T: Send, U>(
    parse: impl Fn() -> crate::Result<T> + Sync,
    setup: impl FnOnce() -> Option<U>,
) -> R<(T, Option<U>)> {
    // This call never outlives the borrowed input spans. No GL objects,
    // callbacks, handles or Lua state cross to the CPU worker.
    std::thread::scope(|scope| {
        let Ok(worker) = std::thread::Builder::new()
            .name("SericaImport".into())
            .stack_size(4 << 20)
            .spawn_scoped(scope, &parse)
        else {
            return Ok((parse()?, None));
        };
        let prepared = setup();
        let value = worker
            .join()
            .map_err(|_| Failure(PANIC, "model import panic"))??;
        Ok((value, prepared))
    })
}

#[cfg(feature = "gles")]
unsafe fn current_device(
    device: &mut std::rc::Weak<crate::gles::Device>,
) -> crate::Result<std::rc::Rc<crate::gles::Device>> {
    let dev = match device.upgrade().filter(|d| d.is_current()) {
        Some(current) => current,
        None => {
            let dev = crate::gles::Device::attach()?;
            *device = std::rc::Rc::downgrade(&dev);
            dev
        }
    };
    Ok(dev)
}
#[cfg(feature = "gles")]
unsafe fn renderer(
    device: &mut std::rc::Weak<crate::gles::Device>,
) -> crate::Result<crate::gles::Renderer> {
    crate::gles::Renderer::new(current_device(device)?)
}

unsafe extern "C" fn model(data: *const Span, count: usize, flags: u32, out: *mut Id) -> i32 {
    entry(|r| {
        let out = output(out)?;
        if flags & !(RETAIN_BC3 | PLAYER_PROFILE | PREPARE_GLES) != 0
            || (flags & PREPARE_GLES != 0 && !cfg!(feature = "gles"))
        {
            return Err(Failure(UNSUPPORTED, "model flags"));
        }
        if r.models.len() >= 1024 {
            return Err(Failure(LIMIT, "active models"));
        }
        let parts = slice(data, count, 1024)?
            .iter()
            .map(|s| slice(s.data, s.len, 256 << 20))
            .collect::<R<Vec<_>>>()?;
        let mode = if flags & RETAIN_BC3 != 0 {
            AtlasStorage::RetainBc3
        } else {
            AtlasStorage::Decoded
        };
        // Match the existing Selenis host's documented asset import
        // profile for newer container headers. PSB v2 remains plain.
        let parse = || {
            read_group_with_options(&parts, mode, |file| {
                let mut options = crate::motion::ParseOptions::default();
                if flags & PLAYER_PROFILE != 0 && file.get(4..6) != Some(&[2, 0]) {
                    options.crypt_seed = Some(49_327_924);
                }
                options
            })
        };
        #[cfg(feature = "gles")]
        let (result, prepared) = if flags & PREPARE_GLES != 0
            && parts.iter().any(|p| p.len() >= 1 << 20)
            && r.device.upgrade().is_none_or(|d| !d.is_current())
        {
            overlap_import(parse, || renderer(&mut r.device).ok())?
        } else {
            (parse()?, None)
        };
        #[cfg(not(feature = "gles"))]
        let result = parse()?;
        let id = next()?;
        r.models.insert(id, result);
        #[cfg(feature = "gles")]
        if let Some(prepared) = prepared {
            r.prepared = Some((id, prepared));
        }
        out.write(id);
        Ok(OK)
    })
}
unsafe extern "C" fn actor(id: Id, out: *mut Id) -> i32 {
    entry(|r| {
        let out = output(out)?;
        let m = r
            .models
            .get(&id)
            .ok_or(Failure(HANDLE, "missing model on this thread"))?
            .clone();
        let handle = r.insert(Actor::new(m)?)?;
        #[cfg(feature = "gles")]
        if r.prepared.as_ref().is_some_and(|(key, _)| *key == id) {
            let prepared = r
                .prepared
                .take()
                .and_then(|(_, v)| v.current().then_some(v));
            r.live(handle)?.gpu = prepared;
        }
        out.write(handle);
        Ok(OK)
    })
}
unsafe extern "C" fn clone_actor(id: Id, out: *mut Id) -> i32 {
    entry(|r| {
        let out = output(out)?;
        let a = r.live(id)?.actor.script_clone()?;
        out.write(r.insert(a)?);
        Ok(OK)
    })
}
unsafe extern "C" fn assign(dst: Id, src: Id) -> i32 {
    entry(|r| {
        if dst == src {
            r.live(dst)?;
            return Ok(OK);
        }
        let [d, s] = r.actors.get_disjoint_mut([&dst, &src]);
        d.ok_or(NO_ACTOR)?
            .actor
            .player_mut()
            .assign_state(s.ok_or(NO_ACTOR)?.actor.player())?;
        Ok(OK)
    })
}
unsafe extern "C" fn drop_handle(id: Id) -> i32 {
    entry(|r| {
        if r.models.remove(&id).is_some() {
            #[cfg(feature = "gles")]
            if r.prepared.as_ref().is_some_and(|(key, _)| *key == id) {
                r.prepared = None;
            }
            return Ok(OK);
        }
        let retired = r
            .actors
            .remove(&id)
            .ok_or(Failure(HANDLE, "unknown handle"))?;
        #[cfg(feature = "gles")]
        if let Some(mut renderer) = retired.gpu {
            // The host stages replacements before dropping the previous handles.
            // Transfer only an unborrowed renderer with the same immutable
            // model and context, never the Player or a still-published frame.
            let model = retired.actor.player().model_arc();
            if let Some(next) = r.actors.values_mut().find(|live| {
                live.gpu.is_none() && std::ptr::eq(live.actor.player().model(), &*model)
            }) {
                if renderer.rebind(&model) {
                    next.gpu = Some(renderer);
                }
            }
        }
        #[cfg(not(feature = "gles"))]
        drop(retired);
        Ok(OK)
    })
}
unsafe extern "C" fn progress(id: Id, frames: f32) -> i32 {
    entry(|r| {
        r.live(id)?.actor.progress(frames)?;
        Ok(OK)
    })
}
unsafe fn results(sink: Sink, v: &Value) -> R<()> {
    let Some(emit) = sink.emit else { return Ok(()) };
    let item = match v {
        Value::Null => Arg::NIL,
        Value::Bool(b) => Arg::flag(*b),
        Value::Real(n) => Arg::number(*n),
        Value::Int(n) => Arg::number(*n as f64),
        Value::String(s) => Arg::text(s),
        Value::Array(a) => {
            for v in a {
                results(sink, v)?
            }
            return Ok(());
        }
        _ => return Err(Failure(UNSUPPORTED, "result kind")),
    };
    emit(sink.ctx, item);
    Ok(())
}
unsafe extern "C" fn call(id: Id, method: Span, argv: *const Arg, argc: usize, sink: Sink) -> i32 {
    entry(|r| {
        let name = text(method, 128)?;
        let args = slice(argv, argc, 32)?;
        // Reserved host calls. They are distinct from Lua method names and
        // never replace save/restore, which intentionally omit debug logs.
        if name == "@checkpoint" {
            if !args.is_empty() {
                return Err(Failure(INVALID, "checkpoint expects no arguments"));
            }
            let emit = sink
                .emit
                .ok_or(Failure(INVALID, "missing checkpoint receiver"))?;
            let bytes = r.live(id)?.actor.player().capture_checkpoint()?;
            emit(sink.ctx, Arg::bytes(&bytes));
            return Ok(OK);
        }
        if name == "@rollback" {
            let [state] = args else {
                return Err(Failure(INVALID, "rollback expects one checkpoint"));
            };
            if state.tag != BYTES || state.reserved != 0 {
                return Err(Failure(INVALID, "invalid rollback argument"));
            }
            let bytes = slice(state.span.data, state.span.len, 8 << 20)?;
            r.live(id)?.actor.player_mut().restore_checkpoint(bytes)?;
            return Ok(OK);
        }
        if name == "render" {
            if !args.is_empty() {
                return Err(Failure(INVALID, "render expects no arguments"));
            }
            let live = r.actors.get_mut(&id).ok_or(NO_ACTOR)?;
            if live.actor.player().is_hidden() {
                return Ok(OK);
            }
            #[cfg(feature = "gles")]
            {
                let dev = current_device(&mut r.device)?;
                crate::gles::render_current(&dev, &mut live.actor, &mut live.gpu)?;
                return Ok(OK);
            }
            #[cfg(not(feature = "gles"))]
            return Err(Failure(UNSUPPORTED, "GLES feature not compiled"));
        }
        let mut v = Vec::with_capacity(args.len());
        for a in args {
            if a.reserved != 0 {
                return Err(Failure(UNSUPPORTED, "argument flags"));
            }
            v.push(match a.tag {
                NIL => Value::Null,
                BOOL if a.number == 0. || a.number == 1. => Value::Bool(a.number != 0.),
                NUMBER if a.number.is_finite() => Value::Real(a.number),
                TEXT => Value::String(text(a.span, 1 << 20)?.to_owned()),
                _ => return Err(Failure(INVALID, "argument type or number")),
            });
        }
        let value = r.live(id)?.actor.invoke(name, &v)?;
        if !value.is_null() {
            results(sink, &value)?
        }
        Ok(OK)
    })
}
unsafe extern "C" fn save(id: Id, sink: Sink) -> i32 {
    entry(|r| {
        let emit = sink
            .emit
            .ok_or(Failure(INVALID, "missing state receiver"))?;
        let bytes = r.live(id)?.actor.player().capture()?;
        emit(sink.ctx, Arg::bytes(&bytes));
        Ok(OK)
    })
}
unsafe extern "C" fn restore(id: Id, bytes: Span) -> i32 {
    entry(|r| {
        r.live(id)?
            .actor
            .player_mut()
            .restore(slice(bytes.data, bytes.len, 64 << 20)?)?;
        Ok(OK)
    })
}
unsafe extern "C" fn rgba(id: Id, w: u32, h: u32, dst: *mut u8, len: usize, stride: usize) -> i32 {
    entry(|r| {
        if dst.is_null()
            || w == 0
            || h == 0
            || w > 8192
            || h > 8192
            || stride < w as usize * 4
            || len > 512 << 20
            || stride > len / h as usize
        {
            return Err(Failure(INVALID, "surface range"));
        }
        let Some(frame) = r.live(id)?.actor.frame(w, h)? else {
            return Ok(HIDDEN);
        };
        crate::render::render(&frame, std::slice::from_raw_parts_mut(dst, len), stride)?;
        Ok(OK)
    })
}
#[cfg(feature = "gles")]
unsafe extern "C" fn gles(id: Id, w: u32, h: u32, texture: *mut u32) -> i32 {
    entry(|r| {
        let out = output(texture)?;
        let live = r.actors.get_mut(&id).ok_or(NO_ACTOR)?;
        let Some(frame) = live.actor.frame(w, h)? else {
            return Ok(HIDDEN);
        };
        if !live.gpu.as_ref().is_some_and(|g| g.current()) {
            live.gpu = Some(renderer(&mut r.device)?);
        }
        let renderer = live
            .gpu
            .as_mut()
            .ok_or(Failure(INVALID, "missing renderer"))?;
        out.write(renderer.render(&frame)?);
        Ok(OK)
    })
}
#[cfg(not(feature = "gles"))]
unsafe extern "C" fn gles(_: Id, _: u32, _: u32, _: *mut u32) -> i32 {
    entry(|_| Err(Failure(UNSUPPORTED, "GLES feature not compiled")))
}
unsafe extern "C" fn release_gl(id: Id) -> i32 {
    entry(|r| {
        let live = r.live(id)?;
        #[cfg(feature = "gles")]
        {
            live.gpu = None;
            r.prepared = None;
        }
        #[cfg(not(feature = "gles"))]
        let _ = live;
        Ok(OK)
    })
}
unsafe extern "C" fn counters(id: Id, out: *mut Counters) -> i32 {
    entry(|r| {
        let out = output(out)?;
        let live = r.live(id)?;
        #[cfg(feature = "gles")]
        let stats = live
            .gpu
            .as_ref()
            .map(|g| {
                let s = g.stats();
                Counters {
                    frames: s.frames,
                    draw_calls: s.draw_calls,
                    triangles: s.triangles,
                    position_bytes: s.position_bytes,
                    layout_uploads: s.layout_uploads,
                    layout_bytes: s.layout_bytes,
                    atlas_uploads: s.atlas_uploads,
                    cpu_frames: s.cpu_frames,
                    masks: s.masks,
                    backdrop_copies: s.backdrop_copies,
                }
            })
            .unwrap_or_default();
        #[cfg(not(feature = "gles"))]
        let stats = {
            let _ = live;
            Counters::default()
        };
        out.write(stats);
        Ok(OK)
    })
}
static API: Api = Api {
    header: Header {
        version: VERSION,
        size: std::mem::size_of::<Api>() as u32,
        features: CAP_CHECKPOINT
            | if cfg!(feature = "gles") {
                CAP_GLES | CAP_PREPARE_GLES | CAP_RENDER_CURRENT
            } else {
                0
            },
    },
    model,
    actor,
    clone_actor,
    assign,
    drop_handle,
    call,
    progress,
    save,
    restore,
    rgba,
    gles,
    release_gl,
    counters,
    last_error,
};
/// Returns immutable provider metadata and dispatch slots. No EGL or PSB work
/// is performed at load time. The table lives until the library is unloaded.
#[no_mangle]
pub extern "C" fn serica_rust_v1() -> *const Header {
    &API.header
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_inputs_without_writing_output() {
        let mut sentinel = 9;
        unsafe {
            assert_eq!(model(std::ptr::null(), 1, 0, &mut sentinel), INVALID);
            assert_eq!(model(std::ptr::null(), 1025, 0, &mut sentinel), LIMIT);
            assert_eq!(actor(66, &mut sentinel), HANDLE);
            assert_eq!(progress(0, 1.), HANDLE);
            assert_eq!(
                call(0, Span::new(&[0xff]), std::ptr::null(), 0, Sink::IGNORE),
                INVALID
            );
            assert_eq!(rgba(1, 20, 20, std::ptr::null_mut(), 0, 0), INVALID);
            assert_eq!(sentinel, 9);
            assert!(!last_error().data.is_null());
        }
        assert_eq!(API.header.size as usize, std::mem::size_of::<Api>());
    }
    #[test]
    fn reentry_and_panic_are_contained() {
        assert_eq!(entry(|_| Ok(entry(|_| Ok(0)))), BUSY);
        assert_eq!(entry(|_| panic!("intentional test")), PANIC);
        assert_eq!(entry(|_| Ok(0)), OK);
    }
}

#[cfg(all(test, feature = "gles"))]
mod import_tests {
    use super::*;
    use std::thread;

    #[test]
    fn borrowed_model_setup_never_moves_owner_or_leaks_a_failed_import() {
        let owner = thread::current().id();
        let parent = std::rc::Rc::new(());
        let bytes = [3, 5, 7];
        let ok = overlap_import(
            || Ok((thread::current().id(), bytes[2])),
            || {
                assert_eq!(owner, thread::current().id());
                Some(parent.clone())
            },
        )
        .ok()
        .unwrap();
        if let Some(on_owner) = ok.1 {
            assert!(std::rc::Rc::ptr_eq(&on_owner, &parent));
            assert_ne!(ok.0 .0, owner);
        }
        assert_eq!(ok.0 .1, 7);
        let fail = overlap_import(
            || Err::<(), _>(Error::Invalid("bad model")),
            || Some(parent.clone()),
        );
        assert!(matches!(fail, Err(Failure(INVALID, _))));
        assert_eq!(std::rc::Rc::strong_count(&parent), 1);
    }

    #[test]
    fn prepared_input_is_still_checked_before_publication() {
        let bad = vec![0u8; 1 << 20];
        let mut sentinel = 91;
        assert_eq!(
            unsafe { model(&Span::new(&bad), 1, PREPARE_GLES, &mut sentinel) },
            INVALID
        );
        assert_eq!(sentinel, 91);
        REGISTRY.with(|r| assert!(r.borrow().prepared.is_none()));
    }
}

#[cfg(all(test, target_os = "linux", feature = "gles"))]
#[path = "../tools/reference/current_target.rs"]
mod current_target;
