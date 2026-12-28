// SPDX-License-Identifier: GPL-3.0-or-later
//! Evidence for omitting point-free subtrees. The compiler holds the model
//! alive. The playback snapshot never owns this scratch data.
use super::*;
use crate::graphics::ParentTransform;

const LIMIT: usize = 512;
#[derive(Clone, Copy)]
struct Span {
    parent: ParentTransform,
    depth: u16,
    end: usize,
}
#[derive(Default)]
pub(crate) struct PointRuns {
    inputs: Vec<SelectionStamp>,
    spans: Vec<Option<Span>>,
    #[cfg(test)]
    skipped: usize,
}

impl PointRuns {
    fn begin(&mut self, samples: &FrameCache) {
        let n = samples.len().min(LIMIT);
        self.spans.resize(n, None);
        self.inputs.truncate(n);
        let present = self.inputs.len();
        let mut unchanged_end = n;
        // A single backwards pass invalidates every enclosing interval of a
        // changed sample, including intervals not visited on the next walk.
        for (i, input) in samples.selection_stamps().take(n).enumerate().rev() {
            if let Some(old) = self.inputs.get_mut(i) {
                if *old != input {
                    unchanged_end = i;
                    *old = input;
                }
            } else {
                unchanged_end = i;
            }
            if self.spans[i].is_some_and(|s| s.end > unchanged_end) {
                self.spans[i] = None;
            }
        }
        if present < n {
            self.inputs
                .extend(samples.selection_stamps().take(n).skip(present));
        }
        #[cfg(test)]
        {
            self.skipped = 0;
        }
    }
}

impl Build<'_, '_> {
    /// Only entered during physics. On reuse the normal visit counter still
    /// advances over exactly the original number of layers.
    pub(super) fn point_branch(&mut self, ctx: Context<'_>) -> bool {
        let Some(runs) = self.runs.as_mut() else {
            return false;
        };
        let start = self.visits;
        let Some(slot) = runs.spans.get_mut(start) else {
            return false;
        };
        let Some(parent) = self.workspace.worlds[usize::from(ctx.world)].parent_transform() else {
            *slot = None;
            self.barriers += 1;
            return false;
        };
        if let Some(span) = slot {
            if span.end > start && ctx.depth == span.depth && span.parent == parent {
                #[cfg(test)]
                {
                    runs.skipped += span.end - start;
                }
                self.visits = span.end;
                return true;
            }
        }
        *slot = Some(Span {
            parent,
            depth: ctx.depth,
            end: 0,
        });
        self.stack.push(Visit::PointEnd(start, self.barriers));
        false
    }

    pub(super) fn finish_branch(&mut self, start: usize, barriers: usize) {
        let Some(runs) = self.runs.as_mut() else {
            return;
        };
        let end = self.visits;
        let within = end <= runs.spans.len();
        let slot = &mut runs.spans[start];
        if barriers == self.barriers && within {
            if let Some(span) = slot {
                span.end = end;
            }
        } else {
            *slot = None;
        }
    }
}

pub(crate) fn evaluate(
    model: &Model,
    pose: &Pose,
    samples: &FrameCache,
    records: &mut Records,
    runs: &mut PointRuns,
    out: &mut dyn TargetPoints,
) -> Result<()> {
    runs.begin(samples);
    let result = anchors(model, pose, Some(samples), records, Some(runs), out);
    if result.is_err() {
        runs.spans.clear();
        runs.inputs.clear();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use Value as V;

    fn obj<const N: usize>(pairs: [(&str, V); N]) -> V {
        V::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }
    fn key(t: i64, x: V) -> V {
        obj([
            ("time", V::Int(t)),
            ("type", V::Int(3)),
            ("content", obj([("coord", V::Array(vec![x, V::Int(3)]))])),
        ])
    }
    fn node(kind: i64, x: i64, children: Vec<V>) -> V {
        obj([
            ("type", V::Int(kind)),
            ("label", V::String("root".into())),
            ("frameList", V::Array(vec![key(0, V::Int(x))])),
            ("children", V::Array(children)),
        ])
    }
    fn model(nodes: Vec<V>) -> Arc<Model> {
        let par = obj([
            ("id", V::String("turn".into())),
            ("rangeBegin", V::Int(0)),
            ("rangeEnd", V::Int(2)),
            ("division", V::Int(2)),
        ]);
        let motion = obj([
            ("layer", V::Array(nodes)),
            ("parameter", V::Array(vec![par])),
        ]);
        Arc::new(Model {
            base_chara: "actor".into(),
            base_motion: "idle".into(),
            object: obj([("actor", obj([("motion", obj([("idle", motion)]))]))]),
            ..Model::default()
        })
    }
    fn changing(last: V, children: Vec<V>) -> V {
        obj([
            ("type", V::Int(2)),
            ("parameterize", V::Int(0)),
            (
                "frameList",
                V::Array(vec![key(0, V::Int(1)), key(1, V::Int(4)), key(2, last)]),
            ),
            ("children", V::Array(children)),
        ])
    }
    fn sample(
        model: &Arc<Model>,
        turn: f32,
        runs: &mut PointRuns,
        records: &mut Records,
    ) -> Result<Points> {
        let mut pose = Pose::default();
        pose.variables.insert("turn".into(), turn);
        let mut cache = FrameCache::default();
        cache.evaluate(model, &pose, None, true)?;
        let mut out = Points::new();
        let actual = evaluate(model, &pose, &cache, records, runs, &mut out).map(|()| out);
        assert_eq!(actual, point_shapes(model, &pose));
        actual
    }
    #[test]
    fn unchanged_branches_skip_but_points_and_parent_transforms_stay_live() -> Result<()> {
        let leaf = node(2, 0, vec![node(2, 1, vec![])]);
        let model = model(vec![changing(V::Int(7), vec![leaf, node(1, 9, vec![])])]);
        let (mut runs, mut records) = (PointRuns::default(), Records::default());
        for (turn, expected, skipped) in [
            (0., 10., 0),
            (0., 10., 2),
            (0.5, 11.5, 0),
            (0.5, 11.5, 2),
            (1., 13., 0),
            (2., 16., 0),
            (0., 10., 0),
        ] {
            assert_eq!(
                sample(&model, turn, &mut runs, &mut records)?["root"][0],
                expected
            );
            assert_eq!(runs.skipped, skipped);
        }
        Ok(())
    }
    #[test]
    fn simultaneous_walk_matches_points_and_keeps_draw_errors_out_of_progress() -> Result<()> {
        let m = model(vec![changing(V::Int(9), vec![node(1, 12, vec![])])]);
        let mut cache = FrameCache::default();
        let mut records = Records::default();
        let mut previous = None;
        for t in [0., 0.3, 0.5, 1., 1.9, 2., 1.5, 0.] {
            let mut pose = Pose::default();
            pose.variables.insert("turn".into(), t);
            cache.evaluate(&m, &pose, previous.as_ref(), false)?;
            let mut points = Points::new();
            let scene = sampled_into(&m, &pose, &cache, &mut records, &mut points)?;
            assert_eq!(points, point_shapes(&m, &pose)?);
            assert!(scene.items.is_empty());
            previous = Some(pose);
        }
        let bad = model(vec![node(0, 0, vec![]), node(1, 5, vec![])]);
        let pose = Pose::default();
        cache.evaluate(&bad, &pose, None, true)?;
        let mut compiler = crate::plan::Compiler::new(bad.clone());
        let mut candidate = None;
        let mut points = Points::new();
        compiler.points_into(&bad, &pose, &cache, Some(&mut candidate), &mut points)?;
        assert_eq!(points["root"][0], 5.);
        assert!(candidate.is_none());
        assert!(compiler.frame(&pose, 16, 16).is_err());
        Ok(())
    }
    #[test]
    fn siblings_and_inheritance_do_not_reuse_a_descendants_world() -> Result<()> {
        let point = |name: &str, x| {
            let mut p = node(1, x, vec![]);
            if let V::Object(m) = &mut p {
                m.insert("label".into(), V::String(name.to_owned()));
            }
            p
        };
        let mut inherited = node(2, 70, vec![point("inherited", 5)]);
        if let V::Object(m) = &mut inherited {
            m.insert("inheritMask".into(), V::Int(0x0040_0000));
        }
        let m = model(vec![
            changing(
                V::Int(7),
                vec![
                    node(2, 10, vec![node(2, 20, vec![point("deep", 3)])]),
                    inherited,
                    point("sibling", 6),
                    point("sibling", 99),
                ],
            ),
            node(2, 100, vec![point("end", 4)]),
        ]);
        let mut cache = FrameCache::default();
        let mut records = Records::default();
        let mut prev = None;
        for (clock, base) in [
            (0., 1.),
            (0., 1.),
            (0.5, 2.5),
            (1., 4.),
            (1., 4.),
            (2., 7.),
            (0., 1.),
        ] {
            let mut pose = Pose::default();
            pose.variables.insert("turn".into(), clock);
            cache.evaluate(&m, &pose, prev.as_ref(), false)?;
            let mut got = Points::new();
            let out = sampled_into(&m, &pose, &cache, &mut records, &mut got)?;
            assert_eq!(got["deep"][0], base + 33.);
            assert_eq!(got["inherited"][0], base + 5.);
            assert_eq!(got["sibling"][0], base + 6.);
            assert_eq!(got["end"][0], 104.);
            assert_eq!(got, point_shapes(&m, &pose)?);
            records.recycle(out);
            prev = Some(pose);
        }
        Ok(())
    }

    #[test]
    fn unrequested_anchors_preserve_singular_parent_errors() {
        let mut links = [Warp {
            rest: Affine {
                a: 0.,
                ..Affine::default()
            },
            bounds: Bounds::default(),
            net: [Point::default(); 16],
            division: 4,
            parent: None,
            rigid: false,
            active: true,
        }];
        for active in [true, false] {
            links[0].active = active;
            let expected = warp_point(Point::default(), &links, Some(0)).map(|_| ());
            assert_eq!(validate_warp_path(&links, Some(0)), expected);
            assert_eq!(expected.is_err(), active);
        }
    }

    #[test]
    fn a_late_invalid_descendant_invalidates_its_entire_interval() -> Result<()> {
        let bad = changing(V::String("wrong type".into()), vec![]);
        let model = model(vec![
            node(2, 0, vec![node(2, 1, vec![bad])]),
            node(5, 7, vec![]),
        ]);
        let (mut runs, mut records) = (PointRuns::default(), Records::default());
        sample(&model, 0., &mut runs, &mut records)?;
        sample(&model, 0., &mut runs, &mut records)?;
        assert_eq!(runs.skipped, 3);
        assert!(sample(&model, 2., &mut runs, &mut records).is_err());
        assert!(runs.spans.is_empty());
        assert_eq!(sample(&model, 0., &mut runs, &mut records)?["root"][0], 7.);
        assert_eq!(runs.skipped, 0);
        Ok(())
    }
    #[test]
    fn point_after_bounded_history_still_reached() -> Result<()> {
        let mut leaves = vec![node(2, 0, vec![]); LIMIT + 5];
        leaves.push(node(1, 15, vec![]));
        let model = model(leaves);
        let (mut runs, mut records) = (PointRuns::default(), Records::default());
        sample(&model, 0., &mut runs, &mut records)?;
        assert_eq!(sample(&model, 0., &mut runs, &mut records)?["root"][0], 15.);
        assert_eq!(runs.skipped, LIMIT);
        Ok(())
    }
}
