// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn par(id: &str, a: i64, b: i64, div: i64) -> V {
    obj([
        ("id", text(id)),
        ("rangeBegin", V::Int(a)),
        ("rangeEnd", V::Int(b)),
        ("division", V::Int(div)),
    ])
}
fn key(time: i64, content: V) -> V {
    obj([
        ("time", V::Int(time)),
        ("content", content),
        ("type", V::Int(3)),
    ])
}
fn object(name: &str, motion: V) -> V {
    obj([("unit", obj([("motion", obj([(name, motion)]))]))])
}
fn content(name: &str) -> V {
    obj([("src", text("unit")), ("icon", text(name))])
}

#[test]
fn key_intervals_sparse_content_and_duplicate_times() -> Result<()> {
    let layer = obj([(
        "frameList",
        list([
            key(1, content("first")),
            key(1, content("second")),
            key(5, content("third")),
            key(8, V::Null),
        ]),
    )]);
    assert!(select_frame(&layer, 0.)?.is_none());
    let pair = select_frame(&layer, 2.)?.unwrap();
    assert_eq!(pair.a.field("icon").text(), "second");
    assert_eq!(pair.b.field("icon").text(), "third");
    assert_eq!(pair.fraction, 0.25);
    assert!(pair.interval.includes(1.));
    assert!(!pair.interval.includes(5.));
    let hold = select_frame(&layer, 5.)?.unwrap();
    assert!(std::ptr::eq(hold.a, hold.b));
    assert!(select_frame(&layer, 8.)?.is_none());
    assert!(select_frame(&layer, f64::NAN).is_err());
    Ok(())
}
#[test]
fn parameter_reversed_discrete_and_disabled() -> Result<()> {
    let mut binding = par("turn", 3, -3, 12);
    let V::Object(map) = &mut binding else {
        unreachable!()
    };
    map.insert("discretization".into(), V::Bool(true));
    let mut motion = obj([("parameter", list([binding]))]);
    let mut layer = obj([("parameterize", V::Int(0))]);
    let mut pose = Pose::default();
    pose.variables.insert("turn".into(), -1.99);
    assert_eq!(parameter_frame(&layer, &motion, &pose, 20.)?, 8.);
    pose.variables.insert("turn".into(), 19.);
    assert_eq!(parameter_frame(&layer, &motion, &pose, 20.)?, 0.);
    let V::Object(map) = &mut rows(edit(&mut motion, "parameter"))[0] else {
        unreachable!()
    };
    map.insert("enabled".into(), V::Bool(false));
    assert_eq!(parameter_frame(&layer, &motion, &pose, 20.)?, 20.);
    *edit(&mut layer, "parameterize") = V::Int(-1);
    assert!(parameter_frame(&layer, &motion, &pose, 20.).is_err());
    Ok(())
}
#[test]
fn layered_motion_bounds_and_cached_eye_selection() -> Result<()> {
    let layer = obj([
        ("type", V::Int(3)),
        ("parameterize", V::Int(0)),
        (
            "frameList",
            list([key(0, content("branch")), key(4, content("other"))]),
        ),
    ]);
    let root = obj([
        ("parameter", list([par("turn", -1, 1, 4)])),
        ("layer", list([layer])),
    ]);
    let branch = obj([
        (
            "parameter",
            list([par("turn", -2, 3, 4), par("blink", 0, 5, 5)]),
        ),
        ("layer", list([])),
    ]);
    let lib = Arc::new(Model {
        object: object("branch", branch),
        ..Model::default()
    });
    let primary = Arc::new(Model {
        base_chara: "unit".into(),
        base_motion: "base".into(),
        object: object("base", root),
        ..Model::default()
    });
    let composed = Arc::new(Model::compose(vec![lib.clone(), primary.clone()])?);
    let mut pose = Pose::default();
    let ranges = motion_variable_ranges(&composed, &pose)?;
    assert_eq!(ranges["turn"], [-2., 3.]);
    assert_eq!(ranges["blink"], [0., 5.]);
    let motion = find_motion(&composed, None, "unit", "base").unwrap();
    let layer = motion.value.field("layer").at(0).unwrap();
    let mut cache = FrameCache::default();
    cache.evaluate(&composed, &pose, None, true)?;
    assert!(cache.modified());
    assert_eq!(cache.len(), 1);
    let sample = cache.sample(0, layer, motion.value, &pose, 0.)?.unwrap();
    assert_eq!(sample.fraction, 0.5);
    let (child, time) = submotion(&composed, &primary, sample.a)?;
    assert!(std::ptr::eq(child.archive, lib.as_ref()));
    assert_eq!(time, 0.);
    cache.evaluate(&composed, &pose, Some(&pose), false)?;
    assert!(!cache.modified());
    pose.variables.insert("turn".into(), 0.5);
    assert_eq!(
        cache
            .sample(0, layer, motion.value, &pose, 0.)?
            .unwrap()
            .fraction,
        0.75
    );
    pose.variables.insert("turn".into(), 1.);
    let after = cache.sample(0, layer, motion.value, &pose, 0.)?.unwrap();
    assert_eq!(after.a.field("icon").text(), "other");
    assert!(submotion(&composed, &primary, after.a).is_err());
    assert!(!motion_variable_ranges(&composed, &pose)?.contains_key("blink"));
    Ok(())
}
#[test]
fn cycle_limit_and_icon_remapping() -> Result<()> {
    let layer = obj([
        ("type", V::Int(3)),
        ("frameList", list([key(0, content("base"))])),
    ]);
    let def = obj([("layer", list([layer]))]);
    let m = Model {
        base_chara: "unit".into(),
        base_motion: "base".into(),
        object: object("base", def),
        ..Model::default()
    };
    assert!(matches!(
        motion_variable_ranges(&m, &Pose::default()),
        Err(Error::Limit(_))
    ));
    let mut lib = Model::default();
    let mut atlas = Atlas::default();
    atlas.icons.insert(
        "new".into(),
        Icon {
            origin_x: 7.,
            ..Icon::default()
        },
    );
    lib.sources.insert("target".into(), atlas);
    let primary = Arc::new(Model {
        source_icon_renames: obj([("a/b", list([text("target"), text("new")]))]),
        ..m
    });
    let composed = Model::compose(vec![Arc::new(lib), primary.clone()])?;
    assert_eq!(
        find_icon(&composed, &primary, "a", "b")?
            .unwrap()
            .1
            .origin_x,
        7.
    );
    Ok(())
}
#[test]
fn combinator_neutral_and_exact_last_row() -> Result<()> {
    let binding = obj([
        ("key", text("x")),
        ("meshCount", V::Int(2)),
        ("rangeBegin", V::Int(0)),
        ("rangeEnd", V::Int(1)),
    ]);
    let op = obj([
        ("variable", binding),
        ("rawMeshList", V::ExtraChunk(0)),
        ("neutralIndex", V::Int(0)),
    ]);
    let layer = obj([("meshCombinator", obj([("combinatorList", list([op]))]))]);
    let mut raw = vec![0; 128];
    for i in 0..32 {
        raw.extend((i as f32 * 2.).to_le_bytes());
    }
    let m = Model {
        extra_chunks: vec![raw],
        ..Model::default()
    };
    let mut vars = BTreeMap::new();
    assert_eq!(combined_patch(&m, &layer, &vars)?, None);
    vars.insert("x".into(), 0.5);
    assert_eq!(combined_patch(&m, &layer, &vars)?.unwrap()[31], 31.);
    assert!(mesh_samples_changed(&layer, &BTreeMap::new(), &vars)?);
    vars.insert("x".into(), 1.);
    assert_eq!(combined_patch(&m, &layer, &vars)?.unwrap()[31], 62.);
    let beyond = BTreeMap::from([("x".to_owned(), 2.)]);
    assert!(!mesh_samples_changed(&layer, &vars, &beyond)?);
    let mut bad = m;
    bad.extra_chunks[0][128..132].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(combined_patch(&bad, &layer, &BTreeMap::new())?, None);
    assert!(combined_patch(&bad, &layer, &vars).is_err());
    vars.insert("x".into(), 0.5);
    assert!(combined_patch(&bad, &layer, &vars).is_err());
    Ok(())
}
#[test]
fn cubic_projection_and_coverage() -> Result<()> {
    let segment = obj([
        ("x", V::nums([0., 1.])),
        ("y", V::nums([0., 1.])),
        ("p", V::nums([0., 0.])),
    ]);
    let path = obj([
        ("x", V::nums([0., 0., 1., 1.])),
        ("y", V::nums([0., 1., 1., 0.])),
        ("t", V::nums([0., 1.])),
        ("s", list([segment.clone()])),
    ]);
    let m = Model {
        easing: vec![list([segment])],
        ..Model::default()
    };
    let mut cache = CurveCache::default();
    assert_eq!(cache.easing_weight(&m, Some(&V::Int(0)), 0.5)?, 0.5);
    assert_eq!(cache.project_coordinate_path(&path, 0.5)?, [0.5, 0.75]);
    assert!(cache.project_coordinate_path(&path, 1.5).is_err());
    assert!(cache.easing_weight(&m, Some(&V::Int(1)), 0.).is_err());
    Ok(())
}
