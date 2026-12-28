// SPDX-License-Identifier: GPL-3.0-or-later
//! Linux x86_64 test driver. No rendering, IO or digest in the timed range.
use serica::{motion::AtlasStorage, read_group, Actor, Player};
use std::{env, error::Error, fs};

#[repr(C)]
struct Timespec {
    sec: i64,
    ns: i64,
}
unsafe extern "C" {
    fn clock_gettime(id: i32, tp: *mut Timespec) -> i32;
}
fn ns() -> i64 {
    let mut t = Timespec { sec: 0, ns: 0 };
    // SAFETY: Linux x86_64 CLOCK_THREAD_CPUTIME_ID with a live, aligned output.
    assert_eq!(unsafe { clock_gettime(3, &mut t) }, 0);
    t.sec * 1_000_000_000 + t.ns
}
fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("model path")?;
    if fs::metadata(&path)?.len() > 256 << 20 {
        return Err("archive size".into());
    }
    let model = read_group(&[&fs::read(path)?], AtlasStorage::Decoded)?;
    let seed = 123456789u32 ^ (123456789u32 << 11);
    let epoch = 1700000000u32;
    let mut actor = Actor::from_player(Player::with_seed(
        model,
        epoch ^ (epoch >> 19) ^ seed ^ (seed >> 8),
    )?);
    let p = actor.player_mut();
    p.show();
    p.set_blink_enabled(false);
    p.set_scale(0.86, 0., 0.)?;
    p.set_coord(-75., 435., 0., 0.)?;
    p.progress(0.)?;
    if p.model().timelines.iter().any(|t| t.label == "待機") {
        p.play_timeline("待機", 3)?;
    }
    for i in 0..132 {
        if i % 12 == 0 {
            let b = i % 24 == 0;
            let p = actor.player_mut();
            p.set_variable("face_talk", if b { 5. } else { 0. }, 8., 0.)?;
            p.set_variable("head_LR", if b { 9. } else { -10. }, 11., 0.)?;
            p.set_variable("face_mouth", if b { 19. } else { 8. }, 9., 0.)?;
        }
        let a = ns();
        actor.progress(1.)?;
        let b = ns();
        let frame = actor.frame(1920, 1080)?.ok_or("hidden during timing")?;
        let c = ns();
        let mut bits = 0u64;
        let mut points = 0;
        for m in frame.meshes {
            for p in &m.positions {
                bits = bits.rotate_left(11) ^ p.x.to_bits();
                bits = bits.rotate_left(7) ^ p.y.to_bits();
                points += 1;
            }
        }
        println!(
            "{i} {} {} {bits} {} {} {points}",
            frame.ops.len(),
            frame.meshes.len(),
            b - a,
            c - b
        );
    }
    Ok(())
}
