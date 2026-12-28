// SPDX-License-Identifier: GPL-3.0-or-later
//! No external data or oracle is needed for these comparison checks.
#[path = "../tools/reference/metrics.rs"]
mod metrics;
use metrics::{Delta, Report};
use serica::Value;
use std::collections::BTreeMap;

#[test]
fn position_error_and_missing_vertices_are_separate() {
    let mut d = Delta::default();
    d.stream([2., 4., -1., 8., 7.], [2., 4.5, -3., 8.]);
    assert!(d.different());
    assert_eq!(d.count(), 5);
    assert_eq!(d.matched, 2);
    assert_eq!(d.changed, 2);
    assert_eq!(d.missing, 1);
    assert_eq!(d.maximum, 2.);
    assert_eq!(d.location, Some(2));
    assert_eq!((d.legacy, d.rust), (-1., -3.));
}

#[test]
fn state_comparison_distinguishes_signed_zero_and_missing_names() {
    let a = Value::Object(BTreeMap::from([
        ("x".into(), Value::Real(-0.)),
        ("only_a".into(), Value::Real(5.)),
        ("flags".into(), Value::Array(vec![Value::Bool(true)])),
    ]));
    let b = Value::Object(BTreeMap::from([
        ("x".into(), Value::Real(0.)),
        ("only_b".into(), Value::Real(5.)),
        ("flags".into(), Value::Array(vec![Value::Bool(false)])),
    ]));
    let mut delta = Delta::default();
    delta.values(&a, &b);
    assert_eq!((delta.changed, delta.missing), (2, 2));
    let mut same = Delta::default();
    same.values(&a, &a);
    assert!(!same.different());
}
#[test]
fn pixel_metrics_report_hidden_rgb_alpha_and_coordinates() {
    let mut result = Report::new();
    let reference = [1, 2, 3, 0, 0, 0, 0, 0, 4, 5, 6, 200];
    let current = [3, 2, 3, 0, 0, 0, 0, 0, 4, 5, 4, 180];
    metrics::pixels(&mut result, &reference, &current, [0; 4]);
    let pixels = &result["rgba"];
    assert_eq!(pixels.changed, 2);
    assert_eq!(pixels.maximum, 20.);
    assert_eq!(pixels.location, Some(2));
    assert_eq!(result["red"].maximum, 2.);
    assert_eq!(result["green"].changed, 0);
    assert_eq!(result["blue"].changed, 1);
    assert_eq!(result["alpha"].maximum, 20.);
    assert_eq!(result["visible_pixels"].legacy, 2.);
    assert_eq!(result["visible_pixels"].rust, 2.);
}
#[test]
fn identical_clear_frames_are_not_mistaken_for_visible_coverage() {
    let mut report = Report::new();
    let clear = [40, 80, 121, 0];
    metrics::pixels(&mut report, &clear, &clear, clear);
    assert_eq!(report["visible_pixels"].legacy, 0.);
    assert_eq!(report["rgba"].count(), 1);
    assert!(report.values().all(|m| !m.different()));
}
