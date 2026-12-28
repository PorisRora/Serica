// SPDX-License-Identifier: GPL-3.0-or-later
//! Ordered triangle ranges for limited framebuffer fetch or backdrop copies.
//! An injective region only needs a single snapshot of its destination.
use crate::mesh::Grid;

#[derive(Clone, Copy, Debug)]
pub(super) struct Region {
    // Clamped top-left origin. Indices refer to the current mesh, in draw order.
    pub rect: [i32; 4],
    pub start: i32,
    pub len: i32,
}

impl Region {
    /// Merge consecutive index ranges only when the expanded framebuffer
    /// footprints cannot intersect. A later blend must see every earlier
    /// write. Keep the copied area within a small bound on sparse sprites.
    pub(super) fn merge(&mut self, next: Self) -> bool {
        let [l, t, w, h] = self.rect;
        let [x, y, a, b] = next.rect;
        if self.start + self.len != next.start || (x < l + w && l < x + a && y < t + h && t < y + b)
        {
            return false;
        }
        let x0 = l.min(x);
        let y0 = t.min(y);
        let dx = (l + w).max(x + a) - x0;
        let dy = (t + h).max(y + b) - y0;
        if i64::from(dx) * i64::from(dy)
            > i64::from(w) * i64::from(h) + i64::from(a) * i64::from(b) + 4096
        {
            return false;
        }
        self.rect = [x0, y0, dx, dy];
        self.len += next.len;
        true
    }
}

#[derive(Clone, Copy)]
struct Chart {
    inverse: [[f64; 2]; 2],
    margin: [f64; 2],
}
impl Chart {
    fn new(a: [f32; 2], b: [f32; 2], d: [f32; 2]) -> Self {
        let [ux, uy] = delta(b, a);
        let [vx, vy] = delta(d, a);
        let orientation = (ux * vy - uy * vx).signum();
        let inverse = [
            [vy * orientation, -vx * orientation],
            [-uy * orientation, ux * orientation],
        ];
        // Each edge has two ends. Allow 1/8 pixel per component and end
        // for highp projection and subpixel snapping, plus rounding slack.
        let margin = inverse.map(|r| 0.251 * (r[0].abs() + r[1].abs()));
        Self { inverse, margin }
    }
    #[inline]
    fn accepts(&self, u: [f64; 2], v: [f64; 2]) -> bool {
        let [m, n] = self.inverse;
        let [e, f] = self.margin;
        let a = dot(m, u) - e;
        let d = dot(n, v) - f;
        let off = (dot(m, v) + dot(n, u)).abs() + e + f;
        // For F piecewise affine on a convex domain, J = D(A F).
        // sym(J)>0 implies (A F(p)-A F(q)) dot (p-q)>0 by integration
        // along [p,q]. Therefore no two points can cover the same pixel.
        // A is constant across the region and may also undo a mirror.
        a > 0. && d > 0. && 4. * a * d > off * off
    }
}
#[inline]
fn dot(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}
#[inline]
fn delta(a: [f32; 2], b: [f32; 2]) -> [f64; 2] {
    [a[0] as f64 - b[0] as f64, a[1] as f64 - b[1] as f64]
}
/// A draw that can read a previous draw still cannot safely cover a pixel
/// twice. In one fixed chart, require a positive, strictly column-dominant
/// Jacobian on every triangle, including subpixel rounding uncertainty.
/// Each column is a grid edge. Test it once, not once per incident triangle.
/// The cone is convex: integrating the Jacobian along any segment gives a
/// nonsingular average, hence distinct endpoints cannot map to one position.
pub(super) fn single_sheet(points: &[[f32; 2]], grid: Grid) -> bool {
    let pitch = grid.cols as usize + 1;
    if points.len() != pitch * (grid.rows as usize + 1) || pitch <= 1 || grid.rows == 0 {
        return false;
    }
    let Chart {
        inverse: [x, y],
        margin: [mx, my],
    } = Chart::new(points[0], points[pitch - 1], points[points.len() - pitch]);
    let guard = mx + my;
    for j in 0..=grid.rows as usize {
        let row = &points[j * pitch..][..pitch];
        for (k, &p) in row.iter().enumerate() {
            if !(p[0].abs() <= 8192. && p[1].abs() <= 8192.) {
                return false;
            }
            if k > 0 {
                let u = delta(p, row[k - 1]);
                if dot(x, u) <= dot(y, u).abs() + guard {
                    return false;
                }
            }
            if j > 0 {
                let v = delta(p, points[(j - 1) * pitch + k]);
                if dot(y, v) <= dot(x, v).abs() + guard {
                    return false;
                }
            }
        }
    }
    true
}

struct Partition<'a, F> {
    points: &'a [[f32; 2]],
    columns: usize,
    canvas: [i32; 2],
    emit: F,
    guarded: bool,
}
impl<F: FnMut(Region)> Partition<'_, F> {
    // Intervals are whole rows or a contiguous range of cells within a row.
    // Never sort the runs, including when a patch folds over itself.
    fn range(&mut self, x: usize, y: usize, w: usize, h: usize) {
        let stride = self.columns + 1;
        let get = |i: usize, j: usize| self.points[(y + j) * stride + x + i];
        let chart = Chart::new(get(0, 0), get(w, 0), get(0, h));
        let [mut left, mut top] = self.canvas;
        let (mut right, mut bottom) = (0, 0);
        let mut proven = self.guarded;
        for j in 0..=h {
            for i in 0..=w {
                let p = get(i, j);
                if p[0].abs() > 8192. || p[1].abs() > 8192. {
                    proven = false
                }
                left = left.min(p[0].floor() as i32);
                top = top.min(p[1].floor() as i32);
                right = right.max(p[0].ceil() as i32);
                bottom = bottom.max(p[1].ceil() as i32);
                if proven && i < w && j < h {
                    let (b, c, d) = (get(i + 1, j), get(i + 1, j + 1), get(i, j + 1));
                    proven = chart.accepts(delta(b, p), delta(d, p))
                        && chart.accepts(delta(c, d), delta(c, b));
                }
            }
        }
        left = left.saturating_sub(1).max(0);
        top = top.saturating_sub(1).max(0);
        right = right.saturating_add(1).min(self.canvas[0]);
        bottom = bottom.saturating_add(1).min(self.canvas[1]);
        if right <= left || bottom <= top {
            return;
        }
        let rect = [left, top, right - left, bottom - top];
        let start = ((y * self.columns + x) * 6) as i32;
        if proven {
            (self.emit)(Region {
                rect,
                start,
                len: (w * h * 6) as i32,
            });
        } else if h > 1 {
            self.range(x, y, w, h / 2);
            self.range(x, y + h / 2, w, h - h / 2);
        } else if w > 1 {
            self.range(x, y, w / 2, 1);
            self.range(x + w / 2, y, w - w / 2, 1);
        } else {
            (self.emit)(Region {
                rect,
                start,
                len: 3,
            });
            (self.emit)(Region {
                rect,
                start: start + 3,
                len: 3,
            });
        }
    }
}
pub(super) fn partition(
    points: &[[f32; 2]],
    grid: Grid,
    canvas: [i32; 2],
    guarded: bool,
    emit: impl FnMut(Region),
) {
    let columns = grid.cols as usize;
    let mut p = Partition {
        points,
        columns,
        canvas,
        emit,
        guarded,
    };
    p.range(0, 0, columns, grid.rows as usize)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn column_test_is_strict_for_mirrored_folded_and_tiny_cells() {
        let g = Grid::new(2, 2).unwrap();
        let mut p = [[0.; 2]; 9];
        for (i, v) in p.iter_mut().enumerate() {
            let (x, y) = ((i % 3) as f32, (i / 3) as f32);
            *v = [110. - 20. * x + 4. * y, 4. * x + 18. * y];
        }
        assert!(single_sheet(&p, g));
        let saved = p[4];
        p[4] = p[0];
        assert!(!single_sheet(&p, g));
        p[4] = saved;
        p[8][1] = -20.;
        assert!(!single_sheet(&p, g));
        assert!(!single_sheet(
            &[[0., 0.], [0.05, 0.], [0., 1.], [0.05, 1.]],
            Grid::QUAD
        ));
        assert!(!single_sheet(
            &[[0., 0.], [12., 0.], [0., 12.], [f32::NAN, 10.]],
            Grid::QUAD
        ));
    }
    #[test]
    fn adjacent_disjoint_ranges_only() {
        let mut x = Region {
            rect: [0, 0, 10, 10],
            start: 0,
            len: 6,
        };
        let b = Region {
            rect: [10, 0, 5, 10],
            start: 6,
            len: 12,
        };
        assert!(!x.merge(Region { start: 9, ..b }));
        assert!(!x.merge(Region {
            rect: [9, 2, 3, 2],
            ..b
        }));
        assert!(x.merge(b));
        assert_eq!(x.rect, [0, 0, 15, 10]);
        assert_eq!(x.len, 18);
        assert!(!x.merge(Region {
            start: 18,
            rect: [512, 512, 4, 4],
            ..b
        }));
        assert!(!x.merge(Region {
            start: 18,
            rect: [14, 1, 11, 12],
            ..b
        }));
    }
    #[test]
    fn mirror_is_safe_but_fold_retains_exact_draw_order() {
        let grid = Grid::new(2, 1).unwrap();
        let mut p = [
            [90., 1.],
            [50., 1.],
            [10., 1.],
            [90., 51.],
            [50., 51.],
            [10., 51.],
        ];
        let mut seq = vec![];
        partition(&p, grid, [100, 100], true, |r| seq.push((r.start, r.len)));
        assert_eq!(seq, [(0, 12)]);
        p[2][0] = 85.;
        p[5][0] = 80.;
        seq.clear();
        partition(&p, grid, [100, 100], true, |r| seq.push((r.start, r.len)));
        assert_eq!(seq, [(0, 6), (6, 6)]);
        seq.clear();
        partition(&p, grid, [100, 100], false, |r| seq.push((r.start, r.len)));
        assert_eq!(seq, [(0, 3), (3, 3), (6, 3), (9, 3)]);
    }
}
