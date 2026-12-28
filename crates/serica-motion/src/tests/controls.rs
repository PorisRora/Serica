// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn vec3(x: f32, y: f32, z: f32) -> V {
    obj([("x", V::num(x)), ("y", V::num(y)), ("z", V::num(z))])
}
fn spring() -> V {
    let state = obj([
        ("op", vec3(0., 0., 0.)),
        ("p", vec3(0., 0., 0.)),
        ("pv", vec3(0., 0., 0.)),
        ("ofs", V::num(0)),
    ]);
    obj([
        ("enabled", V::Bool(true)),
        ("baseLayer", text("origin")),
        ("var_lr", text("lr")),
        ("var_ud", text("ud")),
        ("param", state),
        ("gravity", V::num(0)),
        ("spring", V::num(0)),
        ("friction", V::num(0)),
        ("scale_x", V::num(1)),
        ("scale_y", V::num(1)),
    ])
}
fn pendulum() -> V {
    let knots = list([vec3(0., 4., 0.), vec3(0., 8., 0.)]);
    let state = obj([
        ("op", vec3(0., 0., 0.)),
        ("p", knots.clone()),
        ("bp", knots),
        ("pv", list([vec3(0., 0., 0.), vec3(0., 0., 0.)])),
        ("ofs", V::num(0)),
        ("bendR", V::num(0)),
        ("bendS", V::num(0)),
    ]);
    obj([
        ("enabled", V::Bool(true)),
        ("baseLayer", text("origin")),
        ("var_lr", text("tip")),
        ("var_lrm", text("mid")),
        ("var_ud", text("height")),
        ("param", state),
        ("gravity", V::num(0.3)),
        ("friction_x", V::num(0.2)),
        ("friction_y", V::num(0.1)),
        ("b_rate", V::num(0.7)),
        ("v_bound", V::num(0.25)),
        ("ud_eft", V::num(1)),
        ("length", V::nums([4., 4.])),
        ("scale_x", V::nums([1., 1.])),
        ("scale_y", V::nums([1., 1.])),
        ("bend_spd", V::num(0.1)),
        ("bend_vol", V::num(0.4)),
    ])
}
fn origin(_: &Model, _: &Pose, _: &FrameCache) -> Result<Points> {
    Ok(Points::from([("origin".to_owned(), [0., 0.])]))
}
#[test]
fn physics_previous_frame_script_clone_and_snapshot() -> Result<()> {
    let mut p = Player::with_seed(model(obj([("bustControl", list([spring()]))])), 5)?;
    p.set_cached_point_sampler(origin);
    p.progress(1.)?;
    p.set_outer_force("bust", 2., 0., 0., 0.)?;
    p.progress(1.)?;
    let shifted = p.get_variable("lr");
    assert!(shifted < 0.);
    assert_eq!(p.display_pose().variables["lr"], 0.);
    let mut script = p.script_clone()?;
    let mut surface = p.clone();
    assert_eq!(script.get_variable("lr"), shifted);
    script.progress(1.)?;
    assert_eq!(script.get_variable("lr"), 0.);
    surface.progress(1.)?;
    assert!(surface.get_variable("lr") < shifted);
    assert_eq!(surface.pose().variables["lr"], shifted);
    assert_eq!(p.get_variable("lr"), shifted);
    p.skip()?;
    assert_eq!(p.get_variable("lr"), 0.);
    Ok(())
}
#[test]
fn point_failure_keeps_the_entire_preceding_frame() -> Result<()> {
    let mut p = Player::with_seed(model(obj([("bustControl", list([spring()]))])), 7)?;
    p.set_point_sampler(|_, _| Err(Error::Invalid("point traversal")));
    p.set_scale(1.5, 3., 0.)?;
    p.progress(0.)?;
    let bytes = p.capture()?;
    let view = p.pose().clone();
    assert!(p.progress(1.).is_err());
    assert_eq!(p.capture()?, bytes);
    assert_eq!(p.pose(), &view);
    p.set_cached_point_sampler(origin);
    p.progress(1.)?;
    assert!(p.get_scale() > 1.);
    Ok(())
}
#[test]
fn wind_and_pendulum_resume_at_identical_phase() -> Result<()> {
    let mut p = Player::with_seed(
        model(obj([
            ("hairControl", list([pendulum()])),
            ("scale", V::num(1)),
        ])),
        15,
    )?;
    p.set_cached_point_sampler(origin);
    p.start_wind(-4., 4., 0.1, 0.1, 0.5)?;
    p.set_outer_force("hair", 0.25, 0., 0., 0.)?;
    p.progress(1.)?;
    p.progress(8.)?;
    assert_ne!(p.get_variable("tip"), 0.);
    let mut copy = roundtrip(&p)?;
    copy.set_cached_point_sampler(origin);
    for dt in [0., 1., 2.5, 17., 1.1, 0.125] {
        p.progress(dt)?;
        copy.progress(dt)?;
        assert_eq!(p.capture()?, copy.capture()?);
    }
    p.stop_wind();
    p.step()?;
    assert_eq!(p.get_variable("mid"), 0.);
    assert_eq!(p.get_variable("height"), 0.);
    Ok(())
}
#[test]
fn blink_disabling_and_graph_junctions() -> Result<()> {
    let eye = obj([
        ("enabled", V::Bool(true)),
        ("label", text("eye")),
        ("beginFrame", V::num(0)),
        ("endFrame", V::num(10)),
        ("blinkIntervalMin", V::num(1)),
        ("blinkIntervalMax", V::num(1)),
        ("blinkFrameCount", V::num(10)),
        ("blinkEnabled", V::Bool(true)),
        ("edge", list([V::nums([0., 3.]), V::nums([7., 10.])])),
        ("node", list([V::nums([3., 7.])])),
    ]);
    let mut p = Player::with_seed(model(obj([("eyeControl", list([eye]))])), 17)?;
    assert!(p.get_blink_enabled());
    p.progress(1.)?;
    assert_eq!(p.get_variable("eye"), 2.5);
    let mut copy = roundtrip(&p)?;
    p.progress(1.)?;
    copy.progress(1.)?;
    assert_eq!(p.get_variable("eye"), copy.get_variable("eye"));
    p.set_blink_enabled(false);
    p.set_variable("eye", 10., 6., 0.)?;
    p.progress(1.)?;
    close(p.get_variable("eye"), 1.);
    p.progress(2.)?;
    let after_jump = p.get_variable("eye");
    assert!((7.0..8.1).contains(&after_jump));
    p.progress(1.)?;
    close(p.get_variable("eye"), after_jump + 1.);
    p.skip()?;
    p.progress(1.)?;
    assert_eq!(p.get_variable("eye"), 10.);
    Ok(())
}
#[test]
fn mouth_orbit_selector_and_user_channels() -> Result<()> {
    let talk = obj([
        ("enabled", V::Bool(true)),
        ("label", text("form")),
        ("talkLabel", text("talk")),
        ("beginFrame", V::num(1)),
    ]);
    let orbit = obj([
        ("enabled", V::Bool(true)),
        ("interval", V::num(4)),
        ("label", text("wave")),
        ("tween", V::Bool(false)),
        ("orbitFrameList", V::nums([11., 22.])),
    ]);
    let option = |name| {
        obj([
            ("label", text(name)),
            ("offValue", V::num(0)),
            ("onValue", V::num(1)),
        ])
    };
    let selector = obj([
        ("enabled", V::Bool(true)),
        ("label", text("mode")),
        ("optionList", list([option("a"), option("b")])),
    ]);
    let md = obj([
        ("mouthControl", list([talk])),
        ("selectorControl", list([selector])),
        (
            "transitionControl",
            list([controller("a"), controller("b")]),
        ),
        ("orbitControl", list([orbit])),
    ]);
    let mut p = Player::with_seed(model(md), 7)?;
    assert_eq!(p.get_variable("a"), 1.);
    assert_eq!(p.get_variable("form"), 1.);
    p.set_variable("a", 5., 0., 0.)?;
    p.set_variable("form", 3.75, 99., 0.)?;
    p.set_variable("talk", 6., 3., 0.)?;
    p.set_variable("mode", 1., 2., 0.)?;
    p.add_user_defined_variable("extra")?;
    p.set_variable("extra", 8., 4., 0.)?;
    p.progress(1.)?;
    assert_eq!(p.get_variable("wave"), 11.);
    assert_eq!(p.get_variable("form"), 3.);
    close(p.get_variable("talk"), 2.);
    close(p.get_variable("a"), 0.5);
    close(p.get_variable("b"), 0.5);
    close(p.get_variable("extra"), 2.);
    let mut copy = roundtrip(&p)?;
    copy.progress(2.)?;
    assert_eq!(copy.get_variable("wave"), 22.);
    assert_eq!(copy.get_variable("a"), 0.);
    assert_eq!(copy.get_variable("b"), 1.);
    assert_eq!(copy.get_variable("talk"), 6.);
    Ok(())
}
fn stereo_model() -> Arc<Model> {
    let param = obj([
        ("id", text("turn")),
        ("rangeBegin", V::num(-1)),
        ("rangeEnd", V::num(1)),
    ]);
    let motion = obj([("parameter", list([param])), ("layer", list([]))]);
    let md = obj([
        ("format", text("emote")),
        (
            "stereovisionControl",
            obj([("variableMatchList", list([text("turn")]))]),
        ),
    ]);
    Arc::new(Model {
        base_chara: "c".into(),
        base_motion: "m".into(),
        metadata: md,
        object: obj([("c", obj([("motion", obj([("m", motion)]))]))]),
        ..Model::default()
    })
}

#[test]
fn stereo_maps_logical_channels_once_and_preserves_held_eye() -> Result<()> {
    let model = stereo_model();
    let mut p = Player::new(model.clone())?;
    p.set_variable("turn", 0., 0., 0.)?;
    p.set_stereovision(StereoSettings {
        enabled: true,
        parallax: 0.25,
        ..StereoSettings::default()
    })?;
    p.progress(0.)?;
    assert_eq!(p.pose().variables["turn"], 0.25);
    assert_eq!(p.get_variable("turn"), 0.);
    p.call("setStereovisionRenderScreen", &[V::Int(1)])?;
    assert_eq!(p.pose().variables["turn"], -0.25);
    let mut other = Player::new(model)?;
    other.set_stereovision(p.stereovision())?;
    p.assign_state(&other)?;
    let restored = roundtrip(&p)?;
    assert_eq!(restored.pose().variables["turn"], -0.25);
    Ok(())
}
#[test]
fn metadata_reflection_order_and_clamping() -> Result<()> {
    let var = |v| {
        obj([
            ("label", text("x")),
            (
                "frameList",
                list([obj([("frame", V::num(v)), ("label", text("sample"))])]),
            ),
        ])
    };
    let clamp = obj([
        ("enabled", V::Bool(true)),
        ("type", V::Int(1)),
        ("min", V::num(-1)),
        ("max", V::num(1)),
        ("labelX", text("x")),
        ("labelY", text("y")),
    ]);
    let md = obj([
        ("variableList", list([var(1), var(2)])),
        ("mirror", V::Bool(true)),
        (
            "mirrorControl",
            obj([("variableMatchList", list([text("x")]))]),
        ),
        ("clampControl", list([clamp])),
    ]);
    let mut p = Player::new(model(md))?;
    assert_eq!(p.metadata().variables.len(), 1);
    assert_eq!(p.metadata().variables[0].frames[0].value, 2.);
    p.set_variable("x", 1., 0., 0.)?;
    p.set_variable("y", 1., 0., 0.)?;
    p.progress(0.)?;
    close(p.pose().variables["x"], -std::f32::consts::FRAC_1_SQRT_2);
    close(p.pose().variables["y"], std::f32::consts::FRAC_1_SQRT_2);
    Ok(())
}

#[test]
fn embedded_evaluator_is_borrowed_and_never_supersedes_explicit_samplers() -> Result<()> {
    let mut p = Player::with_seed(model(obj([("bustControl", list([spring()]))])), 17)?;
    p.set_embedded_point_sampler(origin);
    p.progress(1.)?;
    let before = p.capture()?;
    let mut reject = |_: &Model, _: &Pose, _: &FrameCache| -> Result<Points> {
        Err(Error::Invalid("failed points"))
    };
    assert!(p.progress_with(1., Some(&mut reject)).is_err());
    assert_eq!(p.capture()?, before);
    p.progress_with(0., Some(&mut reject))?;
    let mut reference = p.clone();
    reference.progress(1.)?;
    p.progress_with(1., Some(&mut origin))?;
    assert_eq!(p.capture()?, reference.capture()?);
    p.set_cached_point_sampler(origin);
    p.progress_with(1., Some(&mut reject))?;
    p.set_point_sampler(|_, _| Err(Error::Invalid("explicit callback")));
    assert_eq!(
        p.progress_with(1., Some(&mut origin)),
        Err(Error::Invalid("explicit callback"))
    );
    Ok(())
}

#[test]
fn stereo_snapshot_keeps_both_eyes_until_progress() -> Result<()> {
    let mut p = Player::with_seed(stereo_model(), 7)?;
    p.set_variable("turn", 0., 0., 0.)?;
    p.progress(0.)?;
    for (enabled, parallax, screen, before, after) in [
        (true, 0.25, 0, 0., 0.25),
        (true, 0.5, 1, -0.25, -0.5),
        (false, 0.5, 1, -0.5, 0.),
    ] {
        p.set_stereovision(StereoSettings {
            enabled,
            parallax,
            screen,
            ..StereoSettings::default()
        })?;
        let mut restored = roundtrip(&p)?;
        for current in [&mut p, &mut restored] {
            assert_eq!(current.display_view()?.variables["turn"], before);
            current.progress(0.)?;
            assert_eq!(current.display_view()?.variables["turn"], after);
        }
    }
    Ok(())
}

#[test]
fn collapsed_physics_reanchors_without_a_force_spike() -> Result<()> {
    let mut p = Player::with_seed(model(obj([("bustControl", list([spring()]))])), 5)?;
    p.set_cached_point_sampler(origin);
    p.progress(1.)?;
    p.set_scale(0., 0., 0.)?;
    p.set_coord(200., 50., 0., 0.)?;
    p.progress(1.)?;
    assert_eq!(p.get_scale(), 0.);
    let mut restored = roundtrip(&p)?;
    restored.set_cached_point_sampler(origin);
    for instance in [&mut p, &mut restored] {
        instance.set_scale(1., 0., 0.)?;
        instance.progress(1.)?;
        assert_eq!(instance.get_scale(), 1.);
        assert_eq!(instance.get_variable("lr"), 0.);
        instance.set_coord(202., 50., 0., 0.)?;
        instance.progress(1.)?;
        assert!(instance.get_variable("lr") < 0.);
    }
    Ok(())
}

#[test]
fn rollback_restores_log_cursor_and_recording_without_persisting_them() -> Result<()> {
    let mut p = simple()?;
    let plain = p.capture()?;
    p.call(
        "setAPILog",
        &[text(concat!(
            "SetCoord 4 8 0 0\nCalcLayerFrameInfo 1\n",
            "SetCoord 6 9 0 0\nCalcLayerFrameInfo 1"
        ))],
    )?;
    p.call("startReplayAPILog", &[])?;
    assert_eq!(p.capture()?, plain);
    let start = p.capture_checkpoint()?;
    p.progress(1.)?;
    let middle = p.capture_checkpoint()?;
    assert_eq!(p.get_coord(), [4., 8.]);
    assert!(p.restore_checkpoint(&start[..start.len() / 2]).is_err());
    assert_eq!(p.capture_checkpoint()?, middle);
    p.call("clearAPILog", &[])?;
    p.restore_checkpoint(&start)?;
    p.progress(1.)?;
    assert_eq!(p.get_coord(), [4., 8.]);
    p.restore_checkpoint(&middle)?;
    p.progress(1.)?;
    assert_eq!(p.get_coord(), [6., 9.]);
    p.call("clearAPILog", &[])?;
    p.call("startRecordAPILog", &[])?;
    let record = p.capture_checkpoint()?;
    p.progress(1.)?;
    p.restore_checkpoint(&record)?;
    assert_eq!(p.call("isRecordingAPILog", &[])?, V::Bool(true));
    assert_eq!(p.call("getAPILog", &[])?, text(""));
    Ok(())
}
