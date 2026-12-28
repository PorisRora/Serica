// SPDX-License-Identifier: GPL-3.0-or-later
//! All means are weighted by pixels, never an unweighted mean of frame means.
#[derive(Clone, Debug, Default)]
pub struct Errors {
    pub pixels: u64,
    pub changed: u64,
    pub gt1: u64,
    pub gt4: u64,
    pub sum: u64,
    pub maximum: u8,
    pub peak_pixel: usize,
    pub peak_channel: usize,
    pub peak_alpha: [u8; 2],
    pub visible_max: u8,
    pub alpha_max: u8,
    pub alpha_sum: u64,
    pub premult_sum: u64,
    pub visible: [u64; 2],
    pub partial: [u64; 2],
    pub lost: u64,
    pub gained: u64,
    pub edges: u64,
    pub edge_changed: u64,
    pub edge_sum: u64,
    pub edge_max: u8,
    pub hidden_rgb: u64,
    pub non_clear: [u64; 2],
}
fn ratio(n: u64, d: u64) -> f64 {
    if d != 0 {
        n as f64 / d as f64
    } else {
        0.
    }
}
impl Errors {
    pub fn measure(cpu: &[u8], gles: &[u8], clear: [u8; 4]) -> Self {
        assert_eq!(cpu.len(), gles.len());
        assert_eq!(cpu.len() % 4, 0);
        let mut out = Self {
            pixels: (cpu.len() / 4) as u64,
            ..Self::default()
        };
        for (i, (a, b)) in cpu
            .as_chunks::<4>()
            .0
            .iter()
            .zip(gles.as_chunks::<4>().0)
            .enumerate()
        {
            let (x, y) = (a[3], b[3]);
            out.non_clear[0] += u64::from(*a != clear);
            out.non_clear[1] += u64::from(*b != clear);
            out.visible[0] += u64::from(x != 0);
            out.visible[1] += u64::from(y != 0);
            out.partial[0] += u64::from(x != 0 && x != 255);
            out.partial[1] += u64::from(y != 0 && y != 255);
            out.lost += u64::from(x != 0 && y == 0);
            out.gained += u64::from(x == 0 && y != 0);
            let edge = (x > 0 && x < 255) || (y > 0 && y < 255) || (x == 0) != (y == 0);
            out.edges += u64::from(edge);
            if a == b {
                continue;
            }
            out.changed += 1;
            out.hidden_rgb += u64::from(x == 0 && y == 0);
            let da = x.abs_diff(y);
            out.alpha_max = out.alpha_max.max(da);
            out.alpha_sum += u64::from(da);
            let mut peak = 0;
            let mut error = 0;
            for k in 0..4 {
                let d = a[k].abs_diff(b[k]);
                error += u64::from(d);
                peak = peak.max(d);
                if d > out.maximum {
                    out.maximum = d;
                    out.peak_pixel = i;
                    out.peak_channel = k;
                    out.peak_alpha = [x, y];
                }
                if k < 3 {
                    let left = u16::from(a[k]) * u16::from(x);
                    let right = u16::from(b[k]) * u16::from(y);
                    out.premult_sum += u64::from(left.abs_diff(right));
                }
            }
            if x != 0 || y != 0 {
                out.visible_max = out.visible_max.max(peak);
            }
            out.sum += error;
            out.gt1 += u64::from(peak > 1);
            out.gt4 += u64::from(peak > 4);
            if edge {
                out.edge_changed += 1;
                out.edge_sum += error;
                out.edge_max = out.edge_max.max(peak);
            }
        }
        out
    }
    pub fn merge(&mut self, from: &Self) {
        if from.maximum > self.maximum {
            self.peak_pixel = from.peak_pixel;
            self.peak_channel = from.peak_channel;
            self.peak_alpha = from.peak_alpha;
            self.maximum = from.maximum;
        }
        self.visible_max = self.visible_max.max(from.visible_max);
        self.alpha_max = self.alpha_max.max(from.alpha_max);
        self.edge_max = self.edge_max.max(from.edge_max);
        for i in 0..2 {
            self.visible[i] += from.visible[i];
            self.partial[i] += from.partial[i];
            self.non_clear[i] += from.non_clear[i];
        }
        self.pixels += from.pixels;
        self.changed += from.changed;
        self.gt1 += from.gt1;
        self.gt4 += from.gt4;
        self.sum += from.sum;
        self.alpha_sum += from.alpha_sum;
        self.premult_sum += from.premult_sum;
        self.lost += from.lost;
        self.gained += from.gained;
        self.edges += from.edges;
        self.edge_changed += from.edge_changed;
        self.edge_sum += from.edge_sum;
        self.hidden_rgb += from.hidden_rgb;
    }
    pub fn mae(&self) -> f64 {
        ratio(self.sum, self.pixels * 4)
    }
    pub fn alpha_mae(&self) -> f64 {
        ratio(self.alpha_sum, self.pixels)
    }
    pub fn premult_rgb_mae(&self) -> f64 {
        ratio(self.premult_sum, self.pixels * 3 * 255)
    }
    pub fn edge_mae(&self) -> f64 {
        ratio(self.edge_sum, self.edges * 4)
    }
    pub fn coverage_iou(&self) -> f64 {
        let union = self.visible[0] + self.gained;
        if union == 0 {
            1.
        } else {
            ratio(self.visible[0] - self.lost, union)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn straight_and_premultiplied_differences_are_separate() {
        let q = Errors::measure(
            &[1, 2, 3, 0, 12, 0, 0, 255],
            &[7, 2, 3, 0, 12, 0, 0, 0],
            [0; 4],
        );
        assert_eq!(q.maximum, 255);
        assert_eq!((q.peak_pixel, q.peak_channel), (1, 3));
        assert_eq!(q.changed, 2);
        assert_eq!(q.mae(), 261. / 8.);
        assert_eq!(q.premult_rgb_mae(), 2.);
        assert_eq!(q.hidden_rgb, 1);
        assert_eq!(q.edges, 1);
        assert_eq!((q.lost, q.gained), (1, 0));
        assert_eq!(q.coverage_iou(), 0.);
    }
    #[test]
    fn combined_mean_is_weighted_by_pixel_count() {
        let mut q = Errors::measure(&[0, 0, 0, 0], &[8, 0, 0, 2], [0; 4]);
        q.merge(&Errors::measure(&[0; 12], &[0; 12], [0; 4]));
        assert_eq!(q.mae(), 10. / 16.);
        assert_eq!(q.edge_mae(), 2.5);
        assert_eq!(q.alpha_mae(), 0.5);
        assert_eq!(q.partial, [0, 1]);
        assert_eq!(q.gained, 1);
        assert_eq!(q.gt1, 1);
        assert_eq!(q.gt4, 1);
    }
}
