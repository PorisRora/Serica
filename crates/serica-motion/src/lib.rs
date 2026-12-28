// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure Rust PSB reader, motion sampler and player. Model data can be shared,
//! while each player owns its clocks, animation queues and physics history.
#![forbid(unsafe_code)]

mod blink;
mod controls;
mod document;
mod graph;
mod metadata;
mod model;
mod physics;
mod player;
mod sampling;
mod state;
mod texture;
mod transition;
mod value;
mod wind;

pub use document::*;
pub use metadata::{Marker, PlayerMetadata, StereoSettings, Variable};
pub use model::*;
pub use player::*;
pub use sampling::*;
pub use state::{decode_state, encode_state};
pub use texture::*;
pub use transition::{controller_exponent, Command, Transition};
pub use value::*;

mod curves;
pub use curves::*;
#[cfg(test)]
mod tests;
