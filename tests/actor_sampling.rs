// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the public Actor boundary with an animated spring and no game files.
use serica::{plan::point_shapes, Actor, Error, Model, Player, Result, Value as V};
use std::sync::Arc;

fn obj<const N: usize>(pairs: [(&str, V); N]) -> V {
    V::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn anchored_model(x: i64) -> Arc<Model> {
    let zero = obj([("x", V::Int(0)), ("y", V::Int(0)), ("z", V::Int(0))]);
    let state = obj([
        ("op", zero.clone()),
        ("p", zero.clone()),
        ("pv", zero),
        ("ofs", V::Int(0)),
    ]);
    let spring = obj([
        ("enabled", V::Bool(true)),
        ("baseLayer", V::String("anchor".into())),
        ("var_lr", V::String("lr".into())),
        ("var_ud", V::String("ud".into())),
        ("param", state),
        ("gravity", V::Int(0)),
        ("spring", V::Int(0)),
        ("friction", V::Int(0)),
        ("scale_x", V::Int(1)),
        ("scale_y", V::Int(1)),
    ]);
    let content = obj([("coord", V::Array(vec![V::Int(x), V::Int(2)]))]);
    let key = obj([("time", V::Int(0)), ("content", content)]);
    let anchor = obj([
        ("type", V::Int(1)),
        ("label", V::String("anchor".into())),
        ("frameList", V::Array(vec![key])),
    ]);
    let idle = obj([("layer", V::Array(vec![anchor]))]);
    Arc::new(Model {
        base_chara: "actor".into(),
        base_motion: "idle".into(),
        object: obj([("actor", obj([("motion", obj([("idle", idle)]))]))]),
        metadata: obj([("bustControl", V::Array(vec![spring]))]),
        ..Model::default()
    })
}

#[test]
fn replacement_tracks_anchors_with_shared_or_distinct_models() -> Result<()> {
    let old = anchored_model(4);
    for (model, standalone) in [
        (old.clone(), false),
        (anchored_model(31), false),
        (old.clone(), true),
    ] {
        let mut actor = Actor::new(old.clone())?;
        assert!(actor.frame(64, 64)?.is_some());
        actor.progress(1.)?;

        let mut reference = Player::with_seed(model.clone(), 42)?;
        reference.set_coord(16., 0., 4., 0.)?;
        *actor.player_mut() = reference.clone();
        reference.set_point_sampler(point_shapes);

        for _ in 0..3 {
            reference.progress(1.)?;
            if standalone {
                actor.player_mut().progress(1.)?;
            } else {
                actor.progress(1.)?;
            }
            assert_eq!(actor.player().capture()?, reference.capture()?);
            assert!(Arc::ptr_eq(actor.frame(64, 64)?.unwrap().model(), &model));
        }
        assert_ne!(reference.get_variable("lr"), 0.);
    }
    Ok(())
}

#[test]
fn explicit_samplers_survive_adoption_replacement_and_clone() -> Result<()> {
    let model = anchored_model(8);
    let mut plain = Player::new(model.clone())?;
    plain.set_point_sampler(|_, _| Err(Error::Invalid("plain")));
    let mut actor = Actor::from_player(plain);
    let before = actor.player().capture()?;
    assert_eq!(actor.progress(1.), Err(Error::Invalid("plain")));
    assert_eq!(actor.player().capture()?, before);

    let mut cached = Player::new(model)?;
    cached.set_cached_point_sampler(|_, _, _| Err(Error::Invalid("cached")));
    *actor.player_mut() = cached;
    let before = actor.player().capture()?;
    assert_eq!(actor.progress(1.), Err(Error::Invalid("cached")));
    assert_eq!(actor.player().capture()?, before);
    assert_eq!(
        actor.script_clone()?.progress(1.),
        Err(Error::Invalid("cached"))
    );
    actor.player_mut().set_point_sampler(point_shapes);
    actor.progress(1.)?;
    Ok(())
}
