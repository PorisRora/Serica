// SPDX-License-Identifier: GPL-3.0-or-later
//! Independent, bounded evaluation of bicubic nets. One lane always belongs to
//! one point. There is no horizontal reduction or change to the control order.
use crate::{Error, Result};
use std::{collections::BTreeMap, mem::size_of, sync::Arc};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
#[repr(C)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub(crate) fn finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}
pub type Net = [Point; 16];
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub x: f64,
    pub y: f64,
}
impl Default for Affine {
    fn default() -> Self {
        Self {
            a: 1.,
            b: 0.,
            c: 0.,
            d: 1.,
            x: 0.,
            y: 0.,
        }
    }
}
impl Affine {
    #[inline]
    pub fn apply(&self, u: f64, v: f64) -> Point {
        Point {
            x: self.x + self.a * u + self.c * v,
            y: self.y + self.b * u + self.d * v,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Bounds {
    pub w: f64,
    pub h: f64,
    pub ox: f64,
    pub oy: f64,
}
impl Bounds {
    pub fn local(self, p: Point) -> Point {
        Point::new(p.x * self.w - self.ox, p.y * self.h - self.oy)
    }
}
#[inline]
pub fn basis(t: f64) -> [f64; 4] {
    let s = 1. - t;
    [s * s * s, 3. * s * s * t, 3. * s * t * t, t * t * t]
}
#[inline]
pub fn eval(p: &Net, u: f64, v: f64) -> Point {
    let a = basis(u);
    let b = basis(v);
    let mut q = Point::default();
    for (row, y) in p.as_chunks::<4>().0.iter().zip(b) {
        for (c, x) in row.iter().zip(a) {
            let w = y * x;
            q.x += w * c.x;
            q.y += w * c.y;
        }
    }
    q
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Grid {
    pub cols: u16,
    pub rows: u16,
}
impl Grid {
    pub const QUAD: Self = Self { cols: 1, rows: 1 };
    pub fn new(cols: u16, rows: u16) -> Result<Self> {
        if !(1..=64).contains(&cols) || !(1..=64).contains(&rows) {
            return Err(Error::Invalid("mesh division"));
        }
        Ok(Self { cols, rows })
    }
    pub fn points(self) -> usize {
        (self.cols as usize + 1) * (self.rows as usize + 1)
    }
    pub fn triangles(self) -> usize {
        2 * self.cols as usize * self.rows as usize
    }
    pub(crate) fn divide(
        w: u32,
        h: u32,
        nominal: u32,
        ratio: f32,
        parent: Option<&Warp>,
    ) -> Result<Self> {
        if w == 0 || h == 0 || !ratio.is_finite() || ratio < 0. {
            return Err(Error::Invalid("grid dimensions"));
        }
        let span = w.checked_add(h).ok_or(Error::Limit("grid extent"))?;
        let mut n = (parent.map_or(nominal, |p| p.division) as f32 * ratio) as u32;
        if let Some(p) = parent {
            let denom = (p.bounds.w as u32)
                .checked_add(p.bounds.h as u32)
                .filter(|n| *n != 0)
                .ok_or(Error::Invalid("grid owner"))?;
            n = span.wrapping_mul(n) / denom;
        }
        let x = w.wrapping_mul(n) / span;
        let axis = |d: u32| (d.clamp(1, 63) + 1) as u16;
        Self::new(axis(x), axis(n.wrapping_sub(x)))
    }
}
/// UVs and triangle winding are immutable and shared by equal subdivisions.
#[derive(Debug)]
pub struct Topology {
    pub grid: Grid,
    pub uv: Box<[Point]>,
    pub indices: Box<[u16]>,
}
impl Topology {
    pub fn new(g: Grid) -> Result<Self> {
        let g = Grid::new(g.cols, g.rows)?;
        let mut uv = Vec::with_capacity(g.points());
        let mut index = Vec::with_capacity(g.triangles() * 3);
        for y in 0..=g.rows {
            let v = f64::from(y) / f64::from(g.rows);
            for x in 0..=g.cols {
                uv.push(Point::new(f64::from(x) / f64::from(g.cols), v));
                if x < g.cols && y < g.rows {
                    let tl = y * (g.cols + 1) + x;
                    let bl = tl + g.cols + 1;
                    index.extend_from_slice(&[tl, bl, tl + 1, tl + 1, bl, bl + 1]);
                }
            }
        }
        Ok(Self {
            grid: g,
            uv: uv.into_boxed_slice(),
            indices: index.into_boxed_slice(),
        })
    }
    fn bytes(&self) -> usize {
        self.uv.len() * size_of::<Point>() + self.indices.len() * 2
    }
}
#[derive(Clone)]
pub(crate) struct Warp {
    pub rest: Affine,
    pub bounds: Bounds,
    pub net: Net,
    pub division: u32,
    pub parent: Option<usize>,
    pub rigid: bool,
    pub active: bool,
}
impl Warp {
    #[inline]
    fn det(&self) -> Result<f64> {
        let d = self.rest.a * self.rest.d - self.rest.b * self.rest.c;
        if d == 0. {
            Err(Error::Unsupported("singular E-mote parent mesh transform"))
        } else {
            Ok(d)
        }
    }
    #[inline]
    fn domain(&self, pos: Point, det: f64) -> Point {
        let m = self.rest;
        let b = self.bounds;
        let (dx, dy) = (pos.x - m.x, pos.y - m.y);
        let (x, y) = ((m.d * dx - m.c * dy) / det, (m.a * dy - m.b * dx) / det);
        Point::new((x + b.ox) / b.w, (y + b.oy) / b.h)
    }
    pub fn map(&self, pos: Point) -> Result<Point> {
        if !self.active {
            return Ok(pos);
        }
        let uv = self.domain(pos, self.det()?);
        Ok(eval(&self.net, uv.x, uv.y))
    }
}
pub(crate) fn validate_warp_path(links: &[Warp], mut index: Option<usize>) -> Result<()> {
    while let Some(i) = index {
        let link = &links[i];
        if link.active {
            link.det()?;
        }
        index = link.parent;
    }
    Ok(())
}

pub(crate) fn warp_point(mut p: Point, links: &[Warp], mut index: Option<usize>) -> Result<Point> {
    while let Some(i) = index {
        let link = &links[i];
        p = link.map(p)?;
        index = link.parent;
    }
    Ok(p)
}
/// The fixed part ends immediately before the first independent control net.
/// A changed domain never reuses weights based on an old parent transform.
pub(crate) struct Mapping<'a> {
    pub transform: Affine,
    pub bounds: Bounds,
    pub own: Option<&'a Net>,
    pub first: Option<usize>,
    pub stop: Option<usize>,
    pub offset: Point,
    pub view: Affine,
    pub canvas: [u32; 2],
}
impl Mapping<'_> {
    #[inline]
    fn origin(&self, p: Point) -> Point {
        let local = self
            .bounds
            .local(self.own.map_or(p, |net| eval(net, p.x, p.y)));
        self.transform.apply(local.x, local.y)
    }
    #[inline]
    fn project(&self, mut p: Point) -> Result<Point> {
        if self.stop.is_some() {
            p.x += self.offset.x;
            p.y += self.offset.y;
        }
        let q = self.view.apply(p.x, p.y);
        if !q.finite() || q.x.abs() > f32::MAX as f64 || q.y.abs() > f32::MAX as f64 {
            return Err(Error::Invalid("non-finite projected vertex"));
        }
        Ok(q)
    }
    fn key(&self, g: Grid, chain: &[ActiveWarp<'_>], levels: usize, out: &mut Vec<u64>) {
        out.clear();
        out.extend([
            g.cols as u64,
            g.rows as u64,
            levels as u64,
            self.own.is_some() as u64,
        ]);
        let put = |out: &mut Vec<u64>, t: Affine, b: Bounds| {
            out.extend([t.a, t.b, t.c, t.d, t.x, t.y, b.w, b.h, b.ox, b.oy].map(f64::to_bits))
        };
        put(out, self.transform, self.bounds);
        if let Some(n) = self.own {
            append_net(out, n)
        }
        for (i, w) in chain.iter().enumerate().take(levels + 1) {
            put(out, w.rest, w.bounds);
            if i < levels {
                append_net(out, &w.net)
            }
        }
    }
}
#[inline]
fn append_net(out: &mut Vec<u64>, net: &Net) {
    let words = net.map(|p| [p.x.to_bits(), p.y.to_bits()]);
    out.extend_from_slice(words.as_flattened());
}

const LANES: usize = 4;
type Row = [f64; LANES];
type Weights = [Row; 16];
#[inline]
fn coeff(uv: &[Point; LANES], len: usize, out: &mut Weights) {
    let mut u = [[0.; LANES]; 4];
    let mut v = u;
    for i in 0..len {
        let a = basis(uv[i].x);
        let b = basis(uv[i].y);
        for k in 0..4 {
            u[k][i] = a[k];
            v[k][i] = b[k];
        }
    }
    for k in 0..16 {
        for i in 0..LANES {
            out[k][i] = v[k / 4][i] * u[k % 4][i];
        }
    }
}
#[cfg(test)]
#[inline]
fn scatter<const N: usize>(w: &Weights, net: &Net, p: &mut [Point; LANES]) {
    let mut x = [0.; LANES];
    let mut y = x;
    for (r, c) in w.iter().zip(net) {
        for i in 0..N {
            x[i] += r[i] * c.x;
            y[i] += r[i] * c.y;
        }
    }
    for i in 0..N {
        p[i] = Point::new(x[i], y[i]);
    }
}
mod packet;

#[cfg(test)]
#[inline]
fn weighted(w: &Weights, n: &Net, p: &mut [Point; LANES], len: usize) {
    match len {
        4 => *p = packet::unprojected(w, n),
        3 => scatter::<3>(w, n, p),
        2 => scatter::<2>(w, n, p),
        1 => scatter::<1>(w, n, p),
        _ => unreachable!(),
    }
}
#[derive(Default)]
struct State {
    signature: Vec<u64>,
    prefix: Vec<u64>,
    blocks: Vec<Weights>,
    valid: bool,
    projection: Option<[u64; 10]>,
}
impl State {
    fn prefix_matches(&self, chain: &[ActiveWarp<'_>], out: &mut Vec<u64>) -> usize {
        // The domain of each following map belongs to the next weight table.
        out.clear();
        for link in chain.iter().take(3) {
            append_net(out, &link.net);
        }
        self.prefix
            .as_chunks::<32>()
            .0
            .iter()
            .zip(out.as_chunks::<32>().0)
            .take_while(|(a, b)| a == b)
            .count()
            .min(chain.len().saturating_sub(1))
    }
}
/// One immutable hierarchy per plan. Adjacent sprites often have the same
/// deforming ancestors. Reuse their ordered path and the *exact* divisors,
/// never a reciprocal or a previous pose's transforms.
pub(crate) struct WarpPaths<'a> {
    links: &'a [Warp],
    last: Option<(Option<usize>, Option<usize>)>,
    active: Vec<ActiveWarp<'a>>,
}
struct ActiveWarp<'a> {
    warp: &'a Warp,
    det: f64,
}
impl std::ops::Deref for ActiveWarp<'_> {
    type Target = Warp;
    fn deref(&self) -> &Self::Target {
        self.warp
    }
}
impl ActiveWarp<'_> {
    fn apply(&self, input: Point) -> Point {
        let uv = self.domain(input, self.det);
        eval(&self.net, uv.x, uv.y)
    }
}
impl<'a> WarpPaths<'a> {
    pub fn new(links: &'a [Warp]) -> Self {
        Self {
            links,
            last: None,
            active: Vec::new(),
        }
    }
    fn resolve(&mut self, map: &Mapping<'_>) -> Result<&[ActiveWarp<'a>]> {
        let key = (map.first, map.stop);
        if self.last != Some(key) {
            self.last = None;
            self.active.clear();
            let mut current = map.first;
            while current != map.stop {
                let i = current.ok_or(Error::Invalid("invalid rigid boundary"))?;
                let link = self.links.get(i).ok_or(Error::Invalid("mesh parent"))?;
                if link.active {
                    if self.active.len() >= 97 {
                        return Err(Error::Limit("mesh depth"));
                    }
                    self.active.push(ActiveWarp {
                        warp: link,
                        det: link.det()?,
                    });
                }
                current = link.parent;
            }
            self.last = Some(key);
        }
        Ok(&self.active)
    }
}

#[derive(Default)]
pub struct GridCompiler {
    topology: BTreeMap<Grid, Arc<Topology>>,
    states: Vec<State>,
    signature: Vec<u64>,
    scratch: Vec<u64>,
    allocated: usize,
    topology_bytes: usize,
    pub hits: u64,
    pub evaluated: u64,
}
impl GridCompiler {
    pub fn topology(&mut self, g: Grid) -> Result<Arc<Topology>> {
        if let Some(t) = self.topology.get(&g) {
            return Ok(t.clone());
        }
        let t = Arc::new(Topology::new(g)?);
        if self.topology_bytes + t.bytes() <= 1024 * 1024 {
            self.topology_bytes += t.bytes();
            self.topology.insert(g, t.clone());
        }
        Ok(t)
    }
    pub fn retained_bytes(&self) -> usize {
        self.allocated + self.topology_bytes
    }
    #[cfg(test)]
    fn generate(
        &mut self,
        index: usize,
        map: &Mapping<'_>,
        links: &[Warp],
        topo: &Topology,
        dst: &mut Vec<Point>,
    ) -> Result<bool> {
        self.generate_prepared(index, map, &mut WarpPaths::new(links), topo, dst)
    }
    /// The compiler owns one immutable-to-readers position buffer per slot.
    /// True means its contents *and* canvas coverage still match. A truncated
    /// slot is recreated with an empty buffer. No buffer is shared by actors.
    pub(crate) fn generate_prepared(
        &mut self,
        index: usize,
        map: &Mapping<'_>,
        paths: &mut WarpPaths<'_>,
        topo: &Topology,
        dst: &mut Vec<Point>,
    ) -> Result<bool> {
        let count = topo.uv.len();
        dst.try_reserve(count.saturating_sub(dst.len()))
            .map_err(|_| Error::Limit("vertex buffer"))?;
        let chain = paths.resolve(map)?;
        let levels = chain.len();
        if levels == 0 || index >= 128 || count < 16 {
            if let Some(state) = self.states.get_mut(index) {
                state.projection = None;
            }
            dst.clear();
            for &uv in topo.uv.iter() {
                let mut p = map.origin(uv);
                for warp in chain {
                    p = warp.apply(p);
                }
                dst.push(map.project(p)?);
            }
            return Ok(false);
        }
        if self.states.len() <= index {
            self.states.resize_with(index + 1, State::default);
        }
        let state = &mut self.states[index];
        let skip = state.prefix_matches(chain, &mut self.scratch);
        // prefix_matches records up to three complete control nets.
        // With a longer moving suffix only the weight table can be reused.
        let full = levels <= 3 && skip + 1 == levels;
        let identical = full && state.prefix == self.scratch;
        std::mem::swap(&mut state.prefix, &mut self.scratch);
        map.key(topo.grid, chain, skip, &mut self.signature);
        let matched = state.valid && state.signature == self.signature;
        let projection = full.then(|| {
            let v = map.view;
            [
                v.a.to_bits(),
                v.b.to_bits(),
                v.c.to_bits(),
                v.d.to_bits(),
                v.x.to_bits(),
                v.y.to_bits(),
                map.offset.x.to_bits(),
                map.offset.y.to_bits(),
                u64::from(map.stop.is_some()),
                (u64::from(map.canvas[0]) << 32) | u64::from(map.canvas[1]),
            ]
        });
        if matched && identical && state.projection == projection && dst.len() == count {
            return Ok(true);
        }
        state.projection = None;
        let n = count.div_ceil(LANES);
        let mut cacheable = state.blocks.len() == n;
        state.valid = false;
        if !matched {
            std::mem::swap(&mut self.signature, &mut state.signature);
            if !cacheable {
                self.allocated -= state.blocks.capacity() * size_of::<Weights>();
                state.blocks = Vec::new();
                if self.allocated + n * size_of::<Weights>() <= 4 * 1024 * 1024
                    && state.blocks.try_reserve_exact(n).is_ok()
                {
                    let charge = state.blocks.capacity() * size_of::<Weights>();
                    if self.allocated + charge <= 4 * 1024 * 1024 {
                        self.allocated += charge;
                        state.blocks.resize(n, [[0.; LANES]; 16]);
                        cacheable = true;
                    } else {
                        state.blocks = Vec::new();
                    }
                }
            }
        } else {
            self.hits += count as u64;
        }
        self.evaluated += count as u64;
        let active = &chain[skip];
        let det = active.det;
        let tail = &chain[skip + 1..];
        // Previous output is invalid until the whole grid has been
        // projected. Reusing its allocation avoids clearing and appending
        // small slices inside the inner loop.
        dst.resize(count, Point::default());
        if !matched {
            let prepare = |uv: &[Point], block: &mut Weights| {
                let mut domain = [Point::default(); LANES];
                for (slot, &p) in domain.iter_mut().zip(uv) {
                    let mut origin = map.origin(p);
                    for warp in &chain[..skip] {
                        origin = warp.apply(origin);
                    }
                    *slot = active.domain(origin, det);
                }
                coeff(&domain, uv.len(), block);
            };
            if !cacheable {
                let mut block = [[0.; LANES]; 16];
                for (uv, out) in topo.uv.chunks(LANES).zip(dst.chunks_mut(LANES)) {
                    prepare(uv, &mut block);
                    packet::run(std::slice::from_ref(&block), &active.net, tail, map, out)?;
                }
                return Ok(false);
            }
            for (uv, block) in topo.uv.chunks(LANES).zip(&mut state.blocks) {
                prepare(uv, block);
            }
        }
        packet::run(&state.blocks, &active.net, tail, map, dst)?;
        state.valid = cacheable;
        state.projection = projection;
        Ok(false)
    }
}

#[cfg(test)]
mod checks {
    use super::*;
    #[test]
    fn weighted_lanes_match_ordered_control_sums() {
        for k in 0..1024 {
            let net = surface(k);
            let uv = std::array::from_fn(|i| {
                Point::new(
                    ((k * 37 + i * 11) % 199) as f64 / 47. - 1.5,
                    ((k * 23 + i * 31) % 163) as f64 / 65. - 0.9,
                )
            });
            let mut w = [[0.; LANES]; 16];
            coeff(&uv, LANES, &mut w);
            let mut expected = [Point::default(); LANES];
            scatter::<4>(&w, &net, &mut expected);
            for n in 1..=LANES {
                let mut got = [Point::default(); LANES];
                weighted(&w, &net, &mut got, n);
                for (got, want) in got[..n].iter().zip(expected) {
                    assert_eq!(
                        [got.x.to_bits(), got.y.to_bits()],
                        [want.x.to_bits(), want.y.to_bits()]
                    );
                }
                assert!(got[n..].iter().all(|p| *p == Point::default()));
            }
        }
    }
    fn surface(k: usize) -> Net {
        std::array::from_fn(|i| {
            let x = ((i % 4) as f64 - 1.5) * 89.;
            let y = ((i / 4) as f64 - 1.5) * 74.;
            let t = ((i + 5 * k) as f64 * 0.47).sin();
            Point::new(x + 15. * t, y - 3.75 * t)
        })
    }
    #[test]
    fn signed_domains_partial_lanes_and_reordered_neighbours() {
        let count = 199;
        let mut uv = [Point::default(); LANES];
        let mut w = [[0.; LANES]; 16];
        for first in (0..count).step_by(LANES) {
            let n = (count - first).min(LANES);
            let mut p = [Point::default(); LANES];
            for (j, q) in uv[..n].iter_mut().enumerate() {
                let s = (first + j) as f64 / count as f64;
                *q = Point::new(1.95 * s - 0.34, (s * 11.).sin());
            }
            coeff(&uv, n, &mut w);
            for k in 0..13 {
                let net = surface(k);
                weighted(&w, &net, &mut p, n);
                for i in 0..n {
                    let truth = eval(&net, uv[i].x, uv[i].y);
                    assert_eq!(p[i].x.to_bits(), truth.x.to_bits());
                    assert_eq!(p[i].y.to_bits(), truth.y.to_bits());
                }
            }
        }
    }
    #[test]
    fn packets_keep_projection_bits_for_nested_motion_and_all_remainders() {
        let mut grid = GridCompiler::default();
        let b = Bounds {
            w: 511.,
            h: 410.,
            ox: 182.,
            oy: 207.,
        };
        let mut links: Vec<_> = (0..4)
            .map(|i| Warp {
                rest: Affine {
                    a: -1.25,
                    b: 0.12,
                    c: -0.3,
                    d: 1.5,
                    x: 2.,
                    y: -0.,
                },
                bounds: b,
                net: surface(i),
                division: 4,
                parent: (i != 3).then_some(i + 1),
                rigid: false,
                active: true,
            })
            .collect();
        let mut map = Mapping {
            transform: Affine {
                b: -0.,
                x: -0.5,
                ..Affine::default()
            },
            bounds: Bounds {
                w: 80.,
                h: 160.,
                ox: 40.,
                oy: 80.,
            },
            own: None,
            first: Some(0),
            stop: None,
            offset: Point::new(-0., 0.37),
            view: Affine {
                a: -1.3,
                b: 0.9,
                c: 0.12,
                d: 1.6,
                x: -0.,
                y: 450.,
            },
            canvas: [1536, 2048],
        };
        let (mut batch, mut scalar) = (Vec::new(), Vec::new());
        for cols in 3..=10 {
            let topo = grid.topology(Grid::new(cols, 4).unwrap()).unwrap();
            for frame in 0..15 {
                map.stop = [Some(1), Some(2), None][frame / 5];
                links[0].net = surface(frame * 3);
                if frame % 3 == 1 {
                    links[1].net = surface(frame + 120);
                }
                grid.generate(0, &map, &links, &topo, &mut batch).unwrap();
                grid.generate(128, &map, &links, &topo, &mut scalar)
                    .unwrap();
                assert_eq!(batch.len(), scalar.len());
                for (a, b) in batch.iter().zip(&scalar) {
                    assert_eq!(
                        [a.x.to_bits(), a.y.to_bits()],
                        [b.x.to_bits(), b.y.to_bits()]
                    );
                }
            }
        }
        // A failed projection must not publish a partially replaced buffer.
        let topo = grid.topology(Grid::new(9, 7).unwrap()).unwrap();
        map.stop = Some(1);
        let view = map.view;
        for bad in [f64::NAN, f64::INFINITY, f64::from(f32::MAX) * 2.] {
            map.view.x = bad;
            assert_eq!(
                grid.generate(0, &map, &links, &topo, &mut batch),
                Err(Error::Invalid("non-finite projected vertex"))
            );
            map.view = view;
            assert!(!grid.generate(0, &map, &links, &topo, &mut batch).unwrap());
            grid.generate(128, &map, &links, &topo, &mut scalar)
                .unwrap();
            assert_eq!(batch, scalar);
            assert!(grid.generate(0, &map, &links, &topo, &mut batch).unwrap());
        }
    }

    #[test]
    fn repeated_warp_changes_only_dynamic_suffix_and_failure_cannot_poison_cache() {
        let mut grid = GridCompiler::default();
        let t = grid.topology(Grid::new(13, 12).unwrap()).unwrap();
        let identity = Affine::default();
        let bounds = Bounds {
            w: 220.,
            h: 180.,
            ox: 110.,
            oy: 90.,
        };
        let mut links: Vec<_> = (0..4)
            .map(|i| Warp {
                rest: identity,
                bounds,
                net: surface(i),
                division: 10,
                parent: (i < 3).then_some(i + 1),
                rigid: false,
                active: true,
            })
            .collect();
        let mut map = Mapping {
            transform: identity,
            bounds,
            own: None,
            first: Some(0),
            stop: None,
            offset: Point::default(),
            view: identity,
            canvas: [1280, 720],
        };
        let (mut fast, mut plain) = (vec![], vec![]);
        for i in 0..32 {
            links[3].net = surface(5 + i);
            if i == 3 {
                links[0].net = surface(42)
            }
            if i == 8 {
                links[2].rest.y = 3.2
            }
            if i == 12 {
                map.view.x = 32.
            }
            if i == 17 {
                links[1].active = false
            }
            if i == 22 {
                links[0].rest.a = 0.;
                assert!(grid.generate(0, &map, &links, &t, &mut fast).is_err());
                links[0].rest = identity;
            }
            if i == 24 {
                map.stop = Some(2);
                map.offset = Point::new(-0.6, 0.5);
            }
            let mut paths = WarpPaths::new(&links);
            grid.generate_prepared(0, &map, &mut paths, &t, &mut fast)
                .unwrap();
            grid.generate_prepared(128, &map, &mut paths, &t, &mut plain)
                .unwrap();
            assert_eq!(fast, plain);
            let mut split = Mapping {
                first: Some(1),
                ..map
            };
            split.stop = Some(2);
            let mut isolated = Vec::new();
            grid.generate_prepared(129, &split, &mut paths, &t, &mut isolated)
                .unwrap();
            grid.generate(129, &split, &links, &t, &mut plain).unwrap();
            assert_eq!(isolated, plain);
            grid.generate(128, &map, &links, &t, &mut plain).unwrap();
            assert_eq!(fast, plain);
        }
        assert!(grid.hits >= t.grid.points() as u64);
        // With only a static prefix, the second visit can establish the
        // final domain. The next visit must be an exact retained projection.
        grid.generate(0, &map, &links, &t, &mut fast).unwrap();
        assert!(grid.generate(0, &map, &links, &t, &mut fast).unwrap());
        assert_eq!(fast, plain);
        for change in 0..7 {
            match change {
                0 => map.canvas[0] += 1,
                1 => map.offset.y += 0.001,
                2 => links[0].net[2].x += 0.125,
                3 => map.view.c = -0.02,
                4 => map.bounds.ox += 0.4,
                5 => fast.clear(),
                _ => links[0].rest.d += 0.01,
            }
            assert!(!grid.generate(0, &map, &links, &t, &mut fast).unwrap());
            grid.generate(128, &map, &links, &t, &mut plain).unwrap();
            assert_eq!(fast, plain);
        }
    }
    #[test]
    #[ignore = "release-only synthetic timing, not device performance"]
    fn weighted_grid_microbenchmark() {
        use std::hint::black_box;
        use std::time::Instant;
        let t = Topology::new(Grid::new(32, 29).unwrap()).unwrap();
        let nets: Vec<_> = (0..240).map(surface).collect();
        let mut run = vec![[[0.; LANES]; 16]; t.grid.points().div_ceil(LANES)];
        for (uv, b) in t.uv.chunks(LANES).zip(&mut run) {
            let mut p = [Point::default(); LANES];
            p[..uv.len()].copy_from_slice(uv);
            coeff(&p, uv.len(), b);
        }
        let mut samples = [vec![], vec![]];
        let mut result = vec![Point::default(); t.grid.points()];
        let mut truth = vec![Point::default(); t.grid.points()];
        for round in 0..8 {
            for j in 0..2 {
                let mode = j ^ (round & 1);
                let start = Instant::now();
                for net in &nets {
                    if mode == 0 {
                        for (dst, uv) in truth.iter_mut().zip(t.uv.iter()) {
                            *dst = eval(net, uv.x, uv.y);
                        }
                        black_box(&truth);
                    } else {
                        for (dst, b) in result.chunks_mut(LANES).zip(&run) {
                            let mut batch = [Point::default(); LANES];
                            weighted(b, net, &mut batch, dst.len());
                            dst.copy_from_slice(&batch[..dst.len()]);
                        }
                        black_box(&result);
                    }
                }
                samples[mode].push(start.elapsed().as_nanos());
            }
            assert_eq!(truth, result);
        }
        println!(
            "points_per_trial={} scalar_ns={:?} retained_ns={:?}",
            nets.len() * t.uv.len(),
            samples[0],
            samples[1]
        );
    }
}
