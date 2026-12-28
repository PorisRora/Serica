// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared, asset-independent comparison arithmetic for the local oracle tool.
use serica::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default)]
pub struct Delta {
    pub matched: usize,
    pub changed: usize,
    pub missing: usize,
    pub maximum: f64,
    pub location: Option<usize>,
    pub legacy: f64,
    pub rust: f64,
}
impl Delta {
    pub fn count(&self) -> usize {
        self.matched + self.changed + self.missing
    }
    pub fn different(&self) -> bool {
        self.changed != 0 || self.missing != 0
    }
    pub fn sample(&mut self, a: f64, b: f64) {
        if a.to_bits() == b.to_bits() && a.is_finite() {
            self.matched += 1;
            return;
        }
        let delta = (a - b).abs();
        if self.location.is_none() || delta > self.maximum {
            self.location = Some(self.count());
            self.maximum = delta;
            self.legacy = a;
            self.rust = b;
        }
        self.changed += 1;
    }
    pub fn equal(&mut self, ok: bool) {
        self.sample(0., if ok { 0. } else { 1. });
    }
    pub fn values(&mut self, a: &Value, b: &Value) {
        use Value::*;
        match (a, b) {
            (Real(x), Real(y)) => self.sample(*x, *y),
            (Int(x), Int(y)) => self.sample(*x as f64, *y as f64),
            (Array(x), Array(y)) => {
                self.missing += x.len().abs_diff(y.len());
                for (l, r) in x.iter().zip(y) {
                    self.values(l, r);
                }
            }
            (Object(x), Object(y)) => {
                for (key, v) in x {
                    if let Some(w) = y.get(key) {
                        self.values(v, w);
                    } else {
                        self.missing += 1;
                    }
                }
                self.missing += y.keys().filter(|k| !x.contains_key(*k)).count();
            }
            _ => self.equal(a == b),
        }
    }
    pub fn stream<T: Into<f64>, U: Into<f64>>(
        &mut self,
        a: impl IntoIterator<Item = T>,
        b: impl IntoIterator<Item = U>,
    ) {
        let mut a = a.into_iter();
        let mut b = b.into_iter();
        loop {
            match (a.next(), b.next()) {
                (Some(l), Some(r)) => self.sample(l.into(), r.into()),
                (Some(_), None) => {
                    self.missing += 1 + a.count();
                    break;
                }
                (None, Some(_)) => {
                    self.missing += 1 + b.count();
                    break;
                }
                (None, None) => break,
            }
        }
    }
}
pub type Report = BTreeMap<&'static str, Delta>;

/// Record both the count of changed pixels and the peak per-channel absolute
/// delta. The pixel index is row-major. Equality includes hidden RGB bytes.
pub fn pixels(report: &mut Report, a: &[u8], b: &[u8], clear: [u8; 4]) {
    let mut rgba = [
        Delta::default(),
        Delta::default(),
        Delta::default(),
        Delta::default(),
    ];
    let mut pixel = Delta::default();
    let (mut visible_a, mut visible_b) = (0usize, 0usize);
    for (l, r) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        visible_a += usize::from(*l != clear);
        visible_b += usize::from(*r != clear);
        if l == r {
            for d in &mut rgba {
                d.matched += 1;
            }
            pixel.matched += 1;
        } else {
            let mut peak = 0u8;
            for i in 0..4 {
                rgba[i].sample(l[i] as f64, r[i] as f64);
                peak = peak.max(l[i].abs_diff(r[i]));
            }
            pixel.sample(0., peak as f64);
        }
    }
    pixel.missing += a.len().abs_diff(b.len()).div_ceil(4);
    for (k, d) in ["red", "green", "blue", "alpha"].into_iter().zip(rgba) {
        report.insert(k, d);
    }
    let mut visible = Delta::default();
    visible.sample(visible_a as f64, visible_b as f64);
    // Retain counts for equal rows as well, so all-clear sequences are visible.
    visible.legacy = visible_a as f64;
    visible.rust = visible_b as f64;
    report.insert("visible_pixels", visible);
    report.insert("rgba", pixel);
}
