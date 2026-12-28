// SPDX-License-Identifier: GPL-3.0-or-later
//! Wire layout shared between providers and hosts. No libserica link dependency.
//! See docs/ABI.md at the workspace root for memory and threading requirements.
#![no_std]
#![forbid(unsafe_code)]
use core::ffi::c_void;
pub const SYMBOL: &[u8] = b"serica_rust_v1\0";
pub const VERSION: u32 = 1;
pub const CAP_GLES: u64 = 1;
/// Optional model flag. Requires a current, host-owned draw context.
pub const CAP_PREPARE_GLES: u64 = 1 << 1;
/// call("render", []) draws the current pose onto the bound color target.
pub const CAP_RENDER_CURRENT: u64 = 1 << 2;
/// Transient actor rollback with the API log and its playback cursor.
pub const CAP_CHECKPOINT: u64 = 1 << 3;
pub const RETAIN_BC3: u32 = 1;
pub const PLAYER_PROFILE: u32 = 2;
pub const PREPARE_GLES: u32 = 1 << 2;
pub const OK: i32 = 0;
pub const HIDDEN: i32 = 1;
pub const INVALID: i32 = -1;
pub const UNSUPPORTED: i32 = -2;
pub const LIMIT: i32 = -3;
pub const HANDLE: i32 = -4;
pub const BUSY: i32 = -5;
pub const PANIC: i32 = -6;
pub const NIL: u32 = 0;
pub const BOOL: u32 = 1;
pub const NUMBER: u32 = 2;
pub const TEXT: u32 = 3;
pub const BYTES: u32 = 4;
pub type Id = u64;
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub data: *const u8,
    pub len: usize,
}
impl Span {
    pub const EMPTY: Self = Self {
        data: core::ptr::null(),
        len: 0,
    };
    #[inline]
    pub fn new(bytes: &[u8]) -> Self {
        Self {
            data: bytes.as_ptr(),
            len: bytes.len(),
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Arg {
    pub tag: u32,
    pub reserved: u32,
    pub number: f64,
    pub span: Span,
}
impl Arg {
    pub const NIL: Self = Self {
        tag: NIL,
        reserved: 0,
        number: 0.,
        span: Span::EMPTY,
    };
    pub fn number(n: f64) -> Self {
        Self {
            tag: NUMBER,
            number: n,
            ..Self::NIL
        }
    }
    pub fn flag(v: bool) -> Self {
        Self {
            tag: BOOL,
            number: u8::from(v) as f64,
            ..Self::NIL
        }
    }
    pub fn text(s: &str) -> Self {
        Self {
            tag: TEXT,
            span: Span::new(s.as_bytes()),
            ..Self::NIL
        }
    }
    pub fn bytes(b: &[u8]) -> Self {
        Self {
            tag: BYTES,
            span: Span::new(b),
            ..Self::NIL
        }
    }
}
/// Synchronous output. The callback may copy its argument, never retain its pointer.
#[repr(C)]
#[derive(Copy, Clone)]
pub struct Sink {
    pub ctx: *mut c_void,
    pub emit: Option<unsafe extern "C" fn(*mut c_void, Arg)>,
}
impl Sink {
    pub const IGNORE: Self = Self {
        ctx: core::ptr::null_mut(),
        emit: None,
    };
}
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Counters {
    pub frames: u64,
    pub draw_calls: u64,
    pub triangles: u64,
    pub position_bytes: u64,
    pub layout_uploads: u64,
    pub layout_bytes: u64,
    pub atlas_uploads: u64,
    pub cpu_frames: u64,
    pub masks: u64,
    pub backdrop_copies: u64,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Header {
    pub version: u32,
    pub size: u32,
    pub features: u64,
}
pub type Entry = unsafe extern "C" fn() -> *const Header;
/// The prefix is immutable across minor revisions. Callers check size and version
/// before casting the returned Header. Every pointer argument is borrowed.
#[repr(C)]
pub struct Api {
    pub header: Header,
    pub model: unsafe extern "C" fn(*const Span, usize, u32, *mut Id) -> i32,
    pub actor: unsafe extern "C" fn(Id, *mut Id) -> i32,
    pub clone_actor: unsafe extern "C" fn(Id, *mut Id) -> i32,
    pub assign: unsafe extern "C" fn(Id, Id) -> i32,
    pub drop_handle: unsafe extern "C" fn(Id) -> i32,
    pub call: unsafe extern "C" fn(Id, Span, *const Arg, usize, Sink) -> i32,
    pub progress: unsafe extern "C" fn(Id, f32) -> i32,
    pub save: unsafe extern "C" fn(Id, Sink) -> i32,
    pub restore: unsafe extern "C" fn(Id, Span) -> i32,
    pub rgba: unsafe extern "C" fn(Id, u32, u32, *mut u8, usize, usize) -> i32,
    pub gles: unsafe extern "C" fn(Id, u32, u32, *mut u32) -> i32,
    pub release_gl: unsafe extern "C" fn(Id) -> i32,
    pub counters: unsafe extern "C" fn(Id, *mut Counters) -> i32,
    pub last_error: unsafe extern "C" fn() -> Span,
}
