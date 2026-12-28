// SPDX-License-Identifier: GPL-3.0-or-later
//! Model-local evaluation, scene compilation and rendering. No game logic.
pub use serica_motion as motion;
pub use serica_motion::{Error, Model, Player, Pose, Result, Value};
mod abi;
#[cfg(feature = "gles")]
pub mod gles;
mod graphics;
#[cfg(feature = "gles")]
mod injectivity;
pub mod mesh;
pub mod plan;
pub mod player;
pub mod render;
mod scene;
pub use player::{read_group, Actor};
pub use serica_abi as wire;

#[cfg(all(test, target_os = "linux", feature = "gles"))]
extern crate self as serica;
