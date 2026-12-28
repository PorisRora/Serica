// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn timeline_normalization_and_clock_visibility() -> Result<()> {
    let mut p = simple()?;
    assert!(!p.is_timeline_playing(""));
    assert!(p.is_loop_timeline("singleA"));
    assert_eq!(p.get_timeline_total_frame_count("singleA"), 0.);
    assert!(!p.is_loop_timeline("still"));
    assert_eq!(p.get_timeline_total_frame_count("still"), 4.);
    p.play_timeline("singleA", 0)?;
    assert!(p.is_timeline_playing("singleＡ"));
    assert_eq!(p.playing_timeline_label_at(0), "singleA");
    assert!(!p.is_loop_timeline("singleA"));
    assert_eq!(p.get_timeline_total_frame_count("singleA"), 3.);
    p.play_timeline("idle", 3)?;
    p.progress(3.)?;
    assert!(!p.is_timeline_playing("singleA"));
    assert_eq!(p.playing_timeline_flags_at(0), 3);
    p.stop_timeline("")?;
    assert!(!p.is_timeline_playing(""));
    assert_eq!(p.get_timeline_blend_ratio("singleA"), 1.);
    p.init_core()?;
    assert_eq!(p.get_timeline_total_frame_count("singleA"), 0.);
    assert_eq!(timeline_key("！ＺＡｚ～　…"), "!ZAz~　…");
    Ok(())
}
#[test]
fn transforms_publish_only_at_control_evaluation() -> Result<()> {
    let mut p = simple()?;
    p.set_coord(4., -3., 0., 0.)?;
    p.set_color(0x654321ab, 0., 0.)?;
    p.set_scale(0.75, 0., 0.)?;
    p.set_rot(0.25, 0., 0.)?;
    p.set_outer_rot(0.5, 0., 0.)?;
    assert_eq!(p.get_coord(), [0.; 2]);
    assert_eq!(p.get_color(), 0x808080ff);
    assert_eq!(p.get_outer_rot(), 0.5);
    p.progress(0.)?;
    assert_eq!(p.get_coord(), [4., -3.]);
    assert_eq!(p.get_state("colorR"), 101.);
    assert_eq!(p.get_state("colorG"), 67.);
    assert_eq!(p.get_state("colorB"), 0.);
    p.set_as_original_scale(true);
    p.progress(0.)?;
    assert_eq!(p.get_scale(), 0.75);
    p.progress(0.5)?;
    assert_eq!(p.get_scale(), 0.375);
    p.set_grayscale(0.5, 0., 0.)?;
    p.progress(0.)?;
    assert_eq!(p.get_grayscale(), 0.);
    let mut restored = roundtrip(&p)?;
    restored.progress(1.)?;
    assert_eq!(restored.get_grayscale(), 127. / 255.);
    Ok(())
}
#[test]
fn step_skip_pass_and_fading_loops() -> Result<()> {
    for (mode, expected) in [("step", 0.75), ("skip", 0.), ("pass", 0.5)] {
        let mut p = simple()?;
        p.play_timeline("idle", 3)?;
        p.progress(1.)?;
        p.fade_out_timeline("idle", 4., 0.)?;
        p.set_coord(4., 12., 4., 0.)?;
        p.progress(1.)?;
        p.call(mode, &[])?;
        p.progress(0.)?;
        assert_eq!(p.get_coord(), [1., 3.]);
        assert_eq!(p.get_timeline_blend_ratio("idle"), 0.75);
        assert_eq!(p.is_timeline_playing("idle"), mode != "step");
        p.progress(1.)?;
        assert_eq!(p.get_timeline_blend_ratio("idle"), expected);
        assert_eq!(
            p.get_coord(),
            if mode == "pass" { [2., 6.] } else { [4., 12.] }
        );
    }
    Ok(())
}
#[test]
fn assignment_preserves_destination_clock_and_held_frame() -> Result<()> {
    let mut source = simple()?;
    source.set_coord(4., 8., 4., 0.)?;
    source.progress(1.)?;
    source.skip()?;
    for dirty in [false, true] {
        let mut target = simple()?;
        target.set_coord(22., 46., 0., 0.)?;
        target.set_variable("only_target", 5., 0., 0.)?;
        target.progress(0.)?;
        if dirty {
            target.set_coord(90., 90., 0., 0.)?;
        }
        target.assign_state(&source)?;
        assert_eq!(target.get_coord(), [22., 46.]);
        let mut other = roundtrip(&target)?;
        assert_eq!(other.pose().variables["only_target"], 5.);
        other.progress(0.)?;
        assert_eq!(other.get_state("coordX"), if dirty { 4. } else { 22. });
        other.progress(1.)?;
        assert_eq!(other.get_coord(), [4., 8.]);
    }
    Ok(())
}
fn animated() -> Result<Player> {
    let mut m = simple()?.model().clone();
    m.timelines[1].variables.push(VariableTrack {
        label: "turn".into(),
        frames: vec![
            VariableKey {
                time: 0.,
                kind: 1,
                content: Some(KeyContent {
                    value: 8.,
                    easing: 0.,
                }),
            },
            VariableKey {
                time: 9.,
                ..VariableKey::default()
            },
        ],
    });
    Player::with_seed(Arc::new(m), 1)
}
#[test]
fn differential_offsets_recue_and_hold() -> Result<()> {
    let mut src = animated()?;
    let mut dst = animated()?;
    src.play_timeline("idle", 3)?;
    src.progress(2.)?;
    assert_eq!(src.pose().variables["turn"], 2.);
    assert_eq!(src.get_variable("turn"), 0.);
    dst.assign_state(&src)?;
    dst.progress(0.)?;
    assert_eq!(dst.pose().variables["turn"], 0.);
    dst.progress(1.)?;
    assert_eq!(dst.pose().variables["turn"], 1.);
    dst.stop_timeline("")?;
    assert!(!dst.is_timeline_playing("idle"));
    let mut restored = roundtrip(&dst)?;
    assert_eq!(restored.display_pose().variables["turn"], 1.);
    restored.progress(0.)?;
    assert_eq!(restored.display_pose().variables["turn"], 0.);
    Ok(())
}
#[test]
fn invalid_cursor_and_failed_advance_are_atomic() -> Result<()> {
    let mut p = animated()?;
    p.play_timeline("idle", 3)?;
    p.progress(2.)?;
    let original = p.capture()?;
    let mut bad = decode_state(&original)?;
    let active = &mut rows(edit(&mut bad, "active"))[0];
    rows(edit(active, "cursors"))[0] = V::Int(1);
    assert!(p.restore_state(&bad).is_err());
    assert!(p.restore(&original[..original.len() - 1]).is_err());
    assert!(p.progress(-1.).is_err());
    assert!(p.progress(f32::NAN).is_err());
    assert!(p.progress(10000.).is_err());
    assert!(p.play_timeline("idle", 8).is_err());
    assert_eq!(p.capture()?, original);
    let mut m = p.model().clone();
    m.timelines[1].loop_end = 0.0001;
    let mut p = Player::new(Arc::new(m))?;
    p.play_timeline("idle", 3)?;
    let before = p.capture()?;
    assert!(matches!(p.progress(2.), Err(Error::Limit(_))));
    assert_eq!(p.capture()?, before);
    Ok(())
}
#[test]
fn queue_uses_full_delta_and_target_equality() -> Result<()> {
    let mut c = Transition::new(1, [0.; 4])?;
    c.set(2., 1., 0., false)?;
    c.set(10., 4., 0., true)?;
    c.process(1.)?;
    assert_eq!(c.get(), 4.);
    c.set(10., 5., 0., false)?;
    assert_eq!(c.queued_commands(), 0);
    c.process(1.)?;
    assert_eq!(c.get(), 6.);
    let mut copy = Transition::from_state(&c.state(), 1)?;
    copy.set(-3., 2., 0., true)?;
    copy.skip();
    assert_eq!(copy.get(), -3.);
    assert_eq!(c.get(), 6.);
    assert!(copy.set(1., f32::from_bits(1), 0., true).is_err());
    assert!(copy.set(f32::INFINITY, 1., 0., false).is_err());
    assert_eq!(copy.get(), -3.);
    Ok(())
}
#[test]
fn script_calls_and_record_replay() -> Result<()> {
    assert_eq!(PLAYER_METHODS.len(), 92);
    assert!(PLAYER_METHODS.windows(2).all(|v| v[0].0 < v[1].0));
    for &(key, n) in PLAYER_METHODS {
        assert_eq!(method_arity(key), Some(n));
    }
    let mut p = simple()?;
    assert!(p.call("unknown", &[]).is_err());
    assert!(p.call("setCoord", &[V::Int(1)]).is_err());
    p.call("startRecordAPILog", &[])?;
    p.set_coord(9., 6., 3., 0.)?;
    p.set_color(0xff0022ee, 0., 0.)?;
    p.progress(1.)?;
    p.set_variable("test", 10., 0., 0.)?;
    p.progress(1.)?;
    p.call("stopRecordAPILog", &[])?;
    let wire = p.call("getAPILog", &[])?;
    assert!(wire.text().contains("CalcLayerFrameInfo 1.000000\r\n"));
    let mut other = simple()?;
    other.call("setAPILog", &[wire])?;
    other.call("startReplayAPILog", &[])?;
    other.progress(4.)?;
    assert_eq!(other.get_coord(), [3., 2.]);
    assert_eq!(other.get_color(), 0xff0022ee);
    other.progress(0.)?;
    assert_eq!(other.pose(), p.pose());
    assert_eq!(other.call("getCoord", &[])?, V::nums([6., 4.]));
    assert_eq!(
        other.call("getCoord", &[V::Null, V::Null])?,
        V::nums([6., 4.])
    );
    other.call(
        "setAPILog",
        &[text(
            "bad\r\nSetScale x 1 2\nSetScale 0x1.8p1 0 0\nCalcLayerFrameInfo 0",
        )],
    )?;
    other.call("startReplayAPILog", &[])?;
    other.progress(1.)?;
    assert_eq!(other.get_scale(), 3.);
    Ok(())
}
#[test]
fn nonloop_pass_submits_authored_remaining_keys() -> Result<()> {
    let mut m = simple()?.model().clone();
    m.timelines[0].variables.push(VariableTrack {
        label: "test".into(),
        frames: vec![
            VariableKey {
                time: 0.,
                kind: 1,
                content: Some(KeyContent {
                    value: 3.,
                    easing: 0.,
                }),
            },
            VariableKey {
                time: 2.,
                kind: 1,
                content: Some(KeyContent {
                    value: 9.,
                    easing: 0.,
                }),
            },
            VariableKey {
                time: 3.,
                ..VariableKey::default()
            },
        ],
    });
    let mut p = Player::new(Arc::new(m))?;
    p.play_timeline("singleA", 0)?;
    assert_eq!(p.get_variable("test"), 3.);
    p.pass()?;
    assert!(!p.is_timeline_playing("singleA"));
    assert_eq!(p.get_variable("test"), 9.);
    Ok(())
}
#[test]
fn display_borrows_settled_samples_and_keeps_immediate_changes_visible() -> Result<()> {
    use std::borrow::Cow;
    let mut p = simple()?;
    assert!(matches!(p.display_view()?, Cow::Borrowed(_)));
    p.set_variable("immediate", 3., 0., 0.)?;
    assert_eq!(p.display_view()?.variables["immediate"], 3.);
    assert_eq!(*p.display_view()?, p.try_display_pose()?);
    p.progress(0.)?;
    assert!(matches!(p.display_view()?, Cow::Borrowed(_)));
    p.set_variable_diff("layer", "immediate", 2., 0., 0.)?;
    assert_eq!(p.display_view()?.variables["immediate"], 5.);
    p.progress(1.)?;
    assert_eq!(*p.display_view()?, p.try_display_pose()?);
    p.set_mesh_division_ratio(0.25)?;
    assert_eq!(p.display_view()?.mesh_ratio, 0.25);
    Ok(())
}

#[test]
fn fade_out_terminates_both_absolute_and_differential_loops() -> Result<()> {
    for flags in [1, 3] {
        let mut p = simple()?;
        p.play_timeline("idle", flags)?;
        p.progress(11.)?;
        p.fade_out_timeline("idle", 4., 0.)?;
        p.progress(0.)?;
        assert_eq!(p.get_timeline_blend_ratio("idle"), 1.);
        p.progress(2.)?;
        assert_eq!(p.get_timeline_blend_ratio("idle"), 0.5);
        assert!(p.is_animating());
        let mut restored = roundtrip(&p)?;
        for current in [&mut p, &mut restored] {
            current.progress(2.)?;
            assert_eq!(current.get_timeline_blend_ratio("idle"), 0.);
            assert!(!current.is_timeline_playing("idle"));
            assert!(!current.is_animating());
        }
    }
    Ok(())
}
