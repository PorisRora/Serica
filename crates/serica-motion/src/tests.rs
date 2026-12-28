// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use std::{collections::BTreeMap, sync::Arc};
use Value as V;
mod archive;
mod controls;
mod playback;
mod sampling;

fn text(s: &str) -> V {
    V::String(s.to_owned())
}
fn list<const N: usize>(v: [V; N]) -> V {
    V::Array(Vec::from(v))
}
fn obj<const N: usize>(rows: [(&str, V); N]) -> V {
    V::dict(rows)
}
fn edit<'a>(v: &'a mut V, name: &str) -> &'a mut V {
    let V::Object(o) = v else {
        panic!("expected fixture dictionary")
    };
    o.get_mut(name).expect("fixture key")
}
fn rows(v: &mut V) -> &mut Vec<V> {
    let V::Array(a) = v else {
        panic!("expected fixture list")
    };
    a
}
fn model(md: V) -> Arc<Model> {
    Arc::new(Model {
        metadata: md,
        ..Model::default()
    })
}
fn controller(label: &str) -> V {
    obj([("enabled", V::Bool(true)), ("label", text(label))])
}
fn simple() -> Result<Player> {
    Player::with_seed(
        Arc::new(Model {
            scale: 2.,
            timelines: vec![
                Timeline {
                    label: "singleＡ".into(),
                    last_time: 3.,
                    loop_begin: -1.,
                    loop_end: -1.,
                    ..Timeline::default()
                },
                Timeline {
                    label: "idle".into(),
                    diff: 1,
                    last_time: 12.,
                    loop_begin: 0.,
                    loop_end: 12.,
                    variables: vec![],
                },
                Timeline {
                    label: "still".into(),
                    last_time: 4.,
                    loop_begin: 1.,
                    loop_end: 1.,
                    ..Timeline::default()
                },
            ],
            ..Model::default()
        }),
        17,
    )
}
fn close(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-5, "{a} vs {b}");
}
fn roundtrip(p: &Player) -> Result<Player> {
    let bytes = p.capture()?;
    let mut next = Player::with_seed(p.model_arc(), 3)?;
    next.restore(&bytes)?;
    assert_eq!(next.capture()?, bytes);
    Ok(next)
}
