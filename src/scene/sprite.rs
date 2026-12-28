// SPDX-License-Identifier: GPL-3.0-or-later
//! Validated, model-local values. Each field is populated only at the first
//! point that the original traversal would need it. Neither poses nor source
//! references escape the traversal.
use super::*;

#[derive(Clone, Copy)]
struct Asset {
    patched: bool,
    bounds: Bounds,
    icon: Option<(usize, Icon)>,
}
#[derive(Clone, Copy, Eq, PartialEq)]
struct Colors {
    time: u64,
    tint: [u32; 4],
    gray: u32,
}
#[derive(Clone, Copy, Eq, PartialEq)]
enum PatchKey {
    Time(u64),
    Inputs([u32; 8]),
}
type SpriteAsset = (Bounds, Option<(usize, Icon)>);
// Tied to Sprite::id, including both keyframe identities and the owning model.
// Only animated warp pairs allocate control rows.
enum Controls {
    Unresolved,
    Plain,
    Pair(Box<[[f32; 2]; 32]>),
}

pub(super) struct Sprite {
    controls: Controls,
    id: [usize; 4],
    pub mode: f64,
    pub flags: u32,
    combined: bool,
    direct_patch: bool,
    patch: Option<(PatchKey, Option<Net>)>,
    asset: Option<Asset>,
    division: Option<u32>,
    colors: Option<(Colors, Material)>,
}
impl Records {
    pub(super) fn sprite(
        &mut self,
        mut index: usize,
        node: &Value,
        owner: &Model,
        input: &SpriteInput<'_, '_>,
    ) -> Result<&mut Sprite> {
        let id = [
            ptr::from_ref(node) as usize,
            ptr::from_ref(owner) as usize,
            input.row.id[1],
            input.row.id[2],
        ];
        // The extra slot bounds scratch space for unusually large traversals.
        index = index.min(RECORD_LIMIT);
        if self.sprites.len() <= index {
            self.sprites.resize_with(index + 1, || None);
        }
        let cell = &mut self.sprites[index];
        if cell.as_ref().is_none_or(|s| s.id != id) {
            let mode = node.field("meshTransform").number_or(0.)?;
            let pair = input.source.pair()?;
            *cell = Some(Sprite {
                controls: Controls::Unresolved,
                id,
                mode,
                flags: mask(node, "meshSyncChildMask", 0),
                combined: mode == 1. && !node.field("meshCombinator").is_null(),
                direct_patch: ptr::eq(pair.a, pair.b) || pair.a.field("mesh").field("cc").is_null(),
                asset: None,
                division: None,
                patch: None,
                colors: None,
            });
        }
        cell.as_mut().ok_or(Error::Invalid("sprite preparation"))
    }
}
impl Sprite {
    pub(super) fn division(&mut self, node: &Value) -> Result<u32> {
        if let Some(v) = self.division {
            return Ok(v);
        }
        let n = node.field("meshDivision").number_or(8.)? as u32;
        self.division = Some(n);
        Ok(n)
    }
    pub(super) fn asset(
        &mut self,
        model: &Model,
        owner: &Model,
        input: &SpriteInput<'_, '_>,
        patched: bool,
    ) -> Result<SpriteAsset> {
        if let Some(asset) = self.asset.filter(|v| v.patched == patched) {
            return Ok((asset.bounds, asset.icon));
        }
        let pair = input.source.pair()?;
        let frame = pair.a;
        let key = input.key(&pair);
        let src = frame.field("src").text();
        let name = frame.field("icon").text();
        let mut icon = None;
        let mut bounds = if src == "blank" {
            if patched {
                blank(name)?
            } else {
                Bounds::default()
            }
        } else {
            let (texture, r) =
                find_icon(model, owner, src, name)?.ok_or(Error::Invalid("missing atlas icon"))?;
            if r.width == 0
                || r.height == 0
                || r.width > texture.width
                || r.height > texture.height
                || r.left > texture.width - r.width
                || r.top > texture.height - r.height
            {
                return Err(Error::Invalid("icon outside atlas"));
            }
            icon = Some((ptr::from_ref(texture) as usize, *r));
            Bounds {
                w: r.width as f64,
                h: r.height as f64,
                ox: r.origin_x,
                oy: r.origin_y,
            }
        };
        let shift = key.offset()?;
        bounds.ox += shift.x;
        bounds.oy += shift.y;
        self.asset = Some(Asset {
            patched,
            bounds,
            icon,
        });
        Ok((bounds, icon))
    }
    pub(super) fn material<'a>(
        &mut self,
        input: &SpriteInput<'a, '_>,
        archive: &'a Model,
        curves: &mut CurveCache<'a>,
        tint: [f32; 4],
        alpha: u32,
        gray: f32,
    ) -> Result<Material> {
        let stamp = Colors {
            time: input.row.frac,
            tint: tint.map(f32::to_bits),
            gray: gray.to_bits(),
        };
        if let Some((prior, mut mat)) = self.colors {
            if prior == stamp {
                mat.opacity = alpha as f64 / 255.;
                return Ok(mat);
            }
        }
        let key = input.key(&input.source.pair()?);
        let mat = key.material(archive, curves, tint, alpha, gray)?;
        if key.direct_color() {
            self.colors = Some((stamp, mat));
        }
        Ok(mat)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn patch<'a>(
        &mut self,
        owner: &'a Model,
        node: &Value,
        input: &SpriteInput<'a, '_>,
        pose: &Pose,
        index: usize,
        cache: Option<&FrameCache>,
        curves: &mut CurveCache<'a>,
    ) -> Result<Option<Net>> {
        if matches!(self.controls, Controls::Plain) {
            return Ok(None);
        }
        let inputs = if self.combined {
            cache.and_then(|c| c.mesh_inputs(index, node, pose))
        } else {
            None
        };
        let stamp = if self.combined {
            inputs.as_ref().map(|v| PatchKey::Inputs(v.bits()))
        } else if self.direct_patch {
            Some(PatchKey::Time(input.row.frac))
        } else {
            // The curve allocator owns the per-walk spline budget.
            None
        };
        if let (Some(last), Some((old, net))) = (stamp, self.patch.as_ref()) {
            if last == *old {
                return Ok(*net);
            }
        }
        let next = if self.combined {
            let controls = match inputs {
                Some(inputs) => inputs.evaluate(owner)?,
                None => combined_patch(owner, node, &pose.variables)?,
            };
            controls.map(|xy| {
                std::array::from_fn(|i| Point::new(xy[2 * i] as f64, xy[2 * i + 1] as f64))
            })
        } else if let (true, Controls::Pair(points)) = (self.direct_patch, &self.controls) {
            let t = curves.easing_weight(owner, None, f64::from_bits(input.row.frac) as f32)?;
            Some(patch_points(points, t))
        } else {
            interpolated_patch(owner, &input.source.pair()?, curves, &mut self.controls)?
        };
        self.patch = stamp.map(|s| (s, next));
        Ok(next)
    }
}
fn interpolated_patch<'a>(
    owner: &'a Model,
    pair: &FrameSelection<'a>,
    curves: &mut CurveCache<'a>,
    state: &mut Controls,
) -> Result<Option<Net>> {
    let controls = |v: &'a Value| -> Result<Option<&'a [Value]>> {
        let data = v.field("mesh").field("bp");
        if data.is_null() {
            return Ok(None);
        }
        let row = data.as_array()?;
        if row.len() != 32 {
            return Err(Error::Unsupported("cubic control points"));
        }
        Ok(Some(row))
    };
    let weight = |curves: &mut CurveCache<'a>| {
        let easing = if ptr::eq(pair.a, pair.b) {
            None
        } else {
            pair.a.field("mesh").get("cc")
        };
        curves.easing_weight(owner, easing, pair.fraction as f32)
    };
    match state {
        Controls::Plain => Ok(None),
        Controls::Pair(points) => Ok(Some(patch_points(points, weight(curves)?))),
        Controls::Unresolved => {
            let a = controls(pair.a)?;
            let b = controls(pair.b)?;
            if a.is_none() && b.is_none() {
                *state = Controls::Plain;
                return Ok(None);
            }
            // Preserve the old error order and validate both endpoints even at zero weight.
            let w = weight(curves)?;
            let mut points = [[0.; 2]; 32];
            for (j, row) in points.iter_mut().enumerate() {
                let i = j / 2;
                let def = if j % 2 == 0 {
                    (i % 4) as f64 / 3.
                } else {
                    (i / 4) as f64 / 3.
                };
                *row = [
                    num(a.map(|z| &z[j]), def)? as f32,
                    num(b.map(|z| &z[j]), def)? as f32,
                ];
            }
            if ptr::eq(pair.a, pair.b) {
                return Ok(Some(patch_points(&points, w)));
            }
            let net = patch_points(&points, w);
            *state = Controls::Pair(Box::new(points));
            Ok(Some(net))
        }
    }
}

fn patch_points(points: &[[f32; 2]; 32], w: f32) -> Net {
    let at = |j: usize| {
        let [u, v] = points[j];
        (if w.abs() < f32::EPSILON {
            u
        } else {
            u * (1. - w) + v * w
        }) as f64
    };
    std::array::from_fn(|i| Point::new(at(i * 2), at(i * 2 + 1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_pairs_preserve_binary32_interpolation() {
        let points =
            std::array::from_fn(|i| [if i == 0 { -0. } else { i as f32 / 19. }, -(i as f32) / 7.]);
        for w in [0., f32::EPSILON / 2., f32::EPSILON, 0.135, 0.99, 1.] {
            for (i, point) in patch_points(&points, w).iter().enumerate() {
                for (j, actual) in [point.x, point.y].into_iter().enumerate() {
                    let [a, b] = points[2 * i + j];
                    let expected = if w.abs() < f32::EPSILON {
                        a
                    } else {
                        a * (1. - w) + b * w
                    };
                    assert_eq!(actual.to_bits(), (expected as f64).to_bits());
                }
            }
        }
    }
}
