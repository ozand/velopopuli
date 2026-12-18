//! Engineered river edges follow mapped shorelines. A road on the far bank cannot
//! qualify a natural shore, even when both banks occupy the same terrain cell.

use std::collections::HashMap;

use super::scenery::{nearest_on_segment, resample, to_segment};
use super::{linear, AreaKind, InfrastructureKind as Kind, RoadKind, Scenery, TriMesh, World, CELLS, CHUNK};

type Point = (f64, f64);
type Cell = (i32, i32);
const GRID: f64 = CHUNK / CELLS as f64;
const WATER_BELOW: f64 = 1.65;
const SPACING: f64 = 2.5;
const RUN: f64 = 20.0;
// A landscaped strip can separate the walk from the coping. Still require
// both the river and a parallel through street on the correct side.
const WALK_REACH: f64 = 6.0;

#[derive(Default)]
pub(super) struct Quays {
    edges: Vec<Edge>,
    nearby: HashMap<Cell, Vec<usize>>,
}

struct Edge {
    a: Point,
    b: Point,
    wet: Point,
    height: [f64; 2],
    water: [f64; 2],
    /// Actual dry edge shared by the paved apron, the water cut and the verge mask.
    apron: [Point; 2],
    rail: bool,
    urban_walk: bool,
    explicit: bool,
}

impl Edge {
    fn pavement(&self) -> [Point; 4] {
        [self.a, self.b, self.apron[1], self.apron[0]]
    }
}

fn shift(p: Point, n: Point, d: f64) -> Point {
    (p.0 + n.0 * d, p.1 + n.1 * d)
}

fn chunk(p: Point) -> Cell {
    ((p.0 / CHUNK).floor() as i32, (p.1 / CHUNK).floor() as i32)
}

fn side(p: Point, q: Point, normal: Point) -> f64 {
    (q.0 - p.0) * normal.0 + (q.1 - p.1) * normal.1
}

fn aligned(a: Point, b: Point, n: Point) -> bool {
    side(a, b, n).abs() < 0.35 * (a.0 - b.0).hypot(a.1 - b.1)
}

impl Quays {
    pub(super) fn new(world: &World, scenery: &Scenery) -> Self {
        let mut out = Self::default();
        if !world.field.has_dem() {
            return out;
        }
        let local = |line: &[[f64; 2]]| line.iter().map(|p| world.route.to_local(p[0], p[1])).collect::<Vec<_>>();
        let mut evidence: HashMap<Cell, Vec<_>> = HashMap::new();
        for feature in &scenery.infrastructure {
            if feature.layer != 0 || !matches!(feature.kind, Kind::Embankment | Kind::RetainingWall | Kind::Railing | Kind::Sidewalk) {
                continue;
            }
            for w in resample(&local(&feature.line), 24.0).windows(2) {
                let (a, b) = (w[0], w[1]);
                let lo = chunk((a.0.min(b.0) - WALK_REACH, a.1.min(b.1) - WALK_REACH));
                let hi = chunk((a.0.max(b.0) + WALK_REACH, a.1.max(b.1) + WALK_REACH));
                for x in lo.0..=hi.0 {
                    for z in lo.1..=hi.1 {
                        evidence.entry((x, z)).or_default().push((feature.kind, a, b));
                    }
                }
            }
        }
        if evidence.is_empty() {
            return out;
        }
        for area in scenery.areas.iter().filter(|area| area.kind == AreaKind::Water) {
            let rings: Vec<_> = area.rings.iter().map(|ring| local(ring)).collect();
            for (index, ring) in rings.iter().enumerate() {
                let mut line = ring.clone();
                if line.len() < 3 {
                    continue;
                }
                if line.first() != line.last() {
                    line.push(line[0]);
                }
                let signed: f64 = line.windows(2).map(|w| w[0].0 * w[1].1 - w[0].1 * w[1].0).sum();
                // A tile can carry multiple outer rings as well as islands.
                // Keep the even-odd rule used by the terrain water mask.
                let nested = rings.iter().enumerate().filter(|(i, other)| *i != index && super::buildings::inside(other, line[0].0, line[0].1)).count();
                let sign = if nested % 2 == 0 { signed.signum() } else { -signed.signum() };
                let mut run = Vec::new();
                for pair in resample(&line, SPACING).windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    let length = (a.0 - b.0).hypot(a.1 - b.1);
                    if length < 1e-4 {
                        continue;
                    }
                    let wet = ((a.1 - b.1) * sign / length, (b.0 - a.0) * sign / length);
                    let middle = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
                    let key = chunk(middle);
                    let Some(features) = evidence.get(&key) else {
                        out.add_run(&mut run);
                        continue;
                    };
                    let mut explicit = false;
                    let mut rail = false;
                    let mut walk = None;
                    for &(kind, u, v) in features {
                        if !aligned(u, v, wet) {
                            continue;
                        }
                        let q = nearest_on_segment(middle, u, v);
                        let d = to_segment(middle, u, v);
                        let across = side(middle, q, wet);
                        if across > 0.6 {
                            continue;
                        }
                        match kind {
                            Kind::Embankment | Kind::RetainingWall if d < 2.0 => explicit = true,
                            Kind::Railing if d < 1.6 => rail = true,
                            Kind::Sidewalk if d <= WALK_REACH && across < -0.5 && walk.is_none_or(|(distance, _, _)| d < distance) => walk = Some((d, u, v)),
                            _ => {}
                        }
                    }
                    if !explicit && !rail && walk.is_none() {
                        out.add_run(&mut run);
                        continue;
                    }
                    // Require a parallel road on the land side and a river or
                    // canal axis on the water side for an inferred urban quay.
                    let river = (key.0 - 1..=key.0 + 1).any(|x| {
                        (key.1 - 1..=key.1 + 1).any(|z| {
                            world
                                .scene
                                .strips
                                .get(&(x, z))
                                .into_iter()
                                .flatten()
                                .any(|s| s.half >= 3.5 && aligned(s.a, s.b, wet) && side(middle, nearest_on_segment(middle, s.a, s.b), wet) > 1.0 && to_segment(middle, s.a, s.b) < 40.0)
                        })
                    });
                    let mut road = false;
                    let mut blocked = false;
                    let mut opening = false;
                    for strip in world.scene.roads_in(key.0, key.1).filter(|s| !s.cap && !s.casing && !s.steel) {
                        let q = nearest_on_segment(middle, strip.a, strip.b);
                        let gap = to_segment(middle, strip.a, strip.b);
                        if aligned(strip.a, strip.b, wet) {
                            if matches!(strip.kind, RoadKind::Main | RoadKind::Major) && side(middle, q, wet) < -strip.half && gap <= 22.0 {
                                road = true;
                            }
                        } else if gap < strip.half + length * 0.5 {
                            // A stair landing can end inside the apron. Keep the
                            // opening in the guard, but do not cut away the paving.
                            if strip.kind.is_path() && side(middle, q, wet) < -strip.half {
                                opening = true;
                            } else {
                                blocked = true;
                                break;
                            }
                        }
                    }
                    if blocked
                        || !(explicit || rail || walk.is_some() && road && river)
                        || world.scene.beside_route(&world.route, middle).is_some_and(|k| k.d < 0.7 || k.d < k.half + length * 0.5 && (k.heading.0 * wet.0 + k.heading.1 * wet.1).abs() > 0.35)
                    {
                        out.add_run(&mut run);
                        continue;
                    }
                    let path = [a, b].map(|p| {
                        // Select the strip following the surveyed promenade. The
                        // nearest line to the river may be an unconnected landing.
                        let target = walk.map_or(p, |(_, u, v)| nearest_on_segment(p, u, v));
                        let key = chunk(p);
                        let closest = world
                            .scene
                            .roads_in(key.0, key.1)
                            .filter(|s| !s.cap && !s.casing && s.kind.is_path() && s.profile_segment.is_some() && aligned(s.a, s.b, wet))
                            .map(|s| (s, nearest_on_segment(p, s.a, s.b)))
                            .filter(|&(_, q)| (p.0 - q.0).hypot(p.1 - q.1) <= WALK_REACH && side(p, q, wet) < 0.)
                            .min_by(|&(_, q), &(_, r)| (q.0 - target.0).hypot(q.1 - target.1).total_cmp(&(r.0 - target.0).hypot(r.1 - target.1)));
                        if let Some((s, q)) = closest {
                            let [a, b, c, d] = s.corners;
                            let near = if to_segment(p, a, d) < to_segment(p, b, c) { nearest_on_segment(p, a, d) } else { nearest_on_segment(p, b, c) };
                            // Overlap by a hand's breadth to cover sub-metre tile
                            // quantisation and sample the actual mitred edge height.
                            let apron = shift(near, wet, -0.1);
                            if side(p, apron, wet) < -0.26 {
                                if let Some(y) = world.road_top(s, apron) {
                                    return (y, apron);
                                }
                            }
                            if let Some(y) = world.road_top(s, q) {
                                return (y, shift(p, wet, -0.4));
                            }
                        }
                        (world.field.roadbed_ground(p.0, p.1), shift(p, wet, -2.5))
                    });
                    let height = path.map(|p| p.0);
                    let apron = path.map(|p| p.1);
                    let water = [0, 1].map(|i| world.water_levels.level_at(shift([a, b][i], wet, 0.15)).unwrap_or(height[i] - WATER_BELOW));
                    run.push(Edge { a, b, wet, height, water, apron, rail: rail && !opening, urban_walk: !opening && walk.is_some() && road && river, explicit: explicit || rail });
                }
                out.add_run(&mut run);
            }
        }
        out
    }

    fn add_run(&mut self, run: &mut Vec<Edge>) {
        let length = run.iter().map(|e| (e.a.0 - e.b.0).hypot(e.a.1 - e.b.1)).sum::<f64>();
        // Both neighbouring strips must use one dry-side vertex at a bend.
        // Leave sharp corners and marked openings independent.
        for i in 1..run.len() {
            let (left, right) = run.split_at_mut(i);
            let (a, b) = (&mut left[i - 1], &mut right[0]);
            if a.b == b.a && a.wet.0 * b.wet.0 + a.wet.1 * b.wet.1 > 0.7 {
                let (p, q) = (a.apron[1], b.apron[0]);
                let seam = ((p.0 + q.0) * 0.5, (p.1 + q.1) * 0.5);
                let height = (a.height[1] + b.height[0]) * 0.5;
                a.apron[1] = seam;
                b.apron[0] = seam;
                a.height[1] = height;
                b.height[0] = height;
            }
        }
        // Use a standard guard only on a sustained raised pedestrian quay.
        // Partial OSM railing coverage defines its own openings on this run.
        let guard = length >= 2.0 * RUN && !run.iter().any(|e| e.rail);
        for mut edge in run.drain(..).filter(|e| e.explicit || length >= RUN) {
            edge.rail |= guard && edge.urban_walk;
            let (cx, cz) = chunk(edge.a);
            for x in cx - 1..=cx + 1 {
                for z in cz - 1..=cz + 1 {
                    self.nearby.entry((x, z)).or_default().push(self.edges.len());
                }
            }
            self.edges.push(edge);
        }
    }

    fn in_chunk(&self, cx: i32, cz: i32) -> impl Iterator<Item = &Edge> {
        self.nearby.get(&(cx, cz)).into_iter().flatten().map(|&i| &self.edges[i])
    }

    pub(super) fn grade(&self, cx: i32, cz: i32, m: usize, pad: usize, h: &mut [f64], trench: &[bool]) {
        let (x0, z0) = (cx as f64 * CHUNK - m as f64 * GRID, cz as f64 * CHUNK - m as f64 * GRID);
        for e in self.in_chunk(cx, cz) {
            let (x, z) = (((e.a.0 - x0) / GRID).round() as i32, ((e.a.1 - z0) / GRID).round() as i32);
            for j in (z - 1).max(0)..=(z + 1).min(pad as i32 - 1) {
                for i in (x - 1).max(0)..=(x + 1).min(pad as i32 - 1) {
                    let k = j as usize * pad + i as usize;
                    let p = (x0 + i as f64 * GRID, z0 + j as f64 * GRID);
                    if trench[k] || to_segment(p, e.a, e.b) > GRID {
                        continue;
                    }
                    if side(e.a, p, e.wet) >= -2.5 {
                        let water = e.water[0].min(e.water[1]);
                        h[k] = h[k].min(water - 0.65);
                    } else if super::pavement::contains(&e.pavement(), p) {
                        // A wider apron can reach a dry vertex on the next tile.
                        h[k] = h[k].min(e.height[0].min(e.height[1]) - 0.08);
                    }
                }
            }
        }
    }

    /// Avoid extending a grassy shoulder through the stone coping into the water.
    pub(super) fn covers_verge(&self, p: Point) -> bool {
        let (cx, cz) = chunk(p);
        self.in_chunk(cx, cz).any(|e| super::pavement::contains(&e.pavement(), p))
    }

    pub(super) fn clip_land(&self, cx: i32, cz: i32, footprints: &mut Vec<[Point; 4]>) {
        let (x, z) = (cx as f64 * CHUNK, cz as f64 * CHUNK);
        for edge in self.in_chunk(cx, cz) {
            let quad = edge.pavement();
            if !quad.iter().all(|p| p.0 < x) && !quad.iter().all(|p| p.0 > x + CHUNK) && !quad.iter().all(|p| p.1 < z) && !quad.iter().all(|p| p.1 > z + CHUNK) {
                footprints.push(quad);
            }
        }
    }

    pub(super) fn draw(&self, mesh: &mut TriMesh) {
        let stone = linear([0.60, 0.59, 0.55]);
        let base = linear([0.38, 0.38, 0.36]);
        let metal = linear([0.16, 0.18, 0.17]);
        for e in &self.edges {
            let p = |i: usize, d, dy| {
                let q = shift([e.a, e.b][i], e.wet, d);
                [q.0, e.height[i] + dy, q.1]
            };
            let normal = [e.wet.0, 0.0, e.wet.1];
            let up = [0., 1., 0.];
            let bottom = |i: usize| p(i, 0., (e.water[i] - e.height[i] - 1.).min(-1.));
            mesh.quad([p(0, 0., 0.12), p(1, 0., 0.12), bottom(1), bottom(0)], normal, [stone, stone, base, base]);
            mesh.quad([p(0, 0., 0.12), p(1, 0., 0.12), p(1, -0.26, 0.12), p(0, -0.26, 0.12)], up, [stone; 4]);
            let dry = [-normal[0], 0., -normal[2]];
            mesh.quad([p(0, -0.26, 0.12), p(1, -0.26, 0.12), p(1, -0.26, -0.25), p(0, -0.26, -0.25)], dry, [stone; 4]);
            let walk = |i: usize| [e.apron[i].0, e.height[i] - 0.025, e.apron[i].1];
            mesh.quad([p(0, -0.26, -0.04), p(1, -0.26, -0.04), walk(1), walk(0)], up, [stone; 4]);
            if e.rail {
                for y in [0.35, 0.98] {
                    let rail = [p(0, -0.1, y), p(1, -0.1, y), p(1, -0.1, y + 0.07), p(0, -0.1, y + 0.07)];
                    mesh.quad(rail, dry, [metal; 4]);
                    mesh.quad(rail, normal, [metal; 4]);
                    mesh.quad([p(0, -0.14, y + 0.07), p(1, -0.14, y + 0.07), p(1, -0.06, y + 0.07), p(0, -0.06, y + 0.07)], up, [metal; 4]);
                }
                let span = (e.a.0 - e.b.0).hypot(e.a.1 - e.b.1);
                let bars = (span / 0.26).ceil() as usize;
                for k in 1..bars {
                    let t = k as f64 / bars as f64;
                    let picket = |offset: f64, y: f64| {
                        let t = t + offset / span;
                        let a = p(0, -0.10, y);
                        let b = p(1, -0.10, y);
                        [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
                    };
                    let quad = [picket(-0.02, 0.12), picket(0.02, 0.12), picket(0.02, 1.0), picket(-0.02, 1.0)];
                    mesh.quad(quad, dry, [metal; 4]);
                    mesh.quad(quad, normal, [metal; 4]);
                }
                // Solid posts join the rails at bends as well as straight runs.
                for i in 0..2 {
                    let [x, y, z] = p(i, -0.12, 0.);
                    let top = [[x - 0.09, y + 1.10, z - 0.09], [x + 0.09, y + 1.10, z - 0.09], [x + 0.09, y + 1.10, z + 0.09], [x - 0.09, y + 1.10, z + 0.09]];
                    mesh.quad(top, up, [stone; 4]);
                    for j in 0..4 {
                        let a = top[j];
                        let b = top[(j + 1) % 4];
                        mesh.quad([a, b, [b[0], y + 0.10, b[2]], [a[0], y + 0.10, a[2]]], [a[0] + b[0] - 2. * x, 0., a[2] + b[2] - 2. * z], [stone, stone, base, base]);
                    }
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::{Area, Dem, Infrastructure, Road, Waterway, WaterwayKind};
    use std::sync::Arc;

    fn point((x, z): Point) -> [f64; 2] {
        [-z / 111195., x / 111195.]
    }
    fn line(points: &[Point]) -> Vec<[f64; 2]> {
        points.iter().copied().map(point).collect()
    }
    fn fixture(mut scenery: Scenery, route_x: f64) -> World {
        let raw = [-150., 150.].map(|z| {
            let [lat, lon] = point((route_x, z));
            RawPoint { lat, lon, ele: Some(100.) }
        });
        let route = Arc::new(build_route("river path", &raw).unwrap());
        if scenery.areas.is_empty() {
            scenery.areas.push(Area { kind: AreaKind::Water, rings: vec![line(&[(-22., -100.), (-2., -100.), (-2., 100.), (-22., 100.)])] });
        }
        World::with_map_course(route, Some(Dem::default()), 0., Some(&scenery), &[], true)
    }

    #[test]
    fn only_a_sustained_urban_sidewalk_on_the_dry_bank_qualifies() {
        let mut scene = Scenery::default();
        scene.infrastructure.push(Infrastructure { kind: Kind::Sidewalk, layer: 0, line: line(&[(0., -90.), (0., 90.)]) });
        scene.waterways.push(Waterway { kind: WaterwayKind::River, line: line(&[(-12., -100.), (-12., 100.)]) });
        let street = |x| Road { kind: RoadKind::Main, oneway: false, bicycle: None, line: line(&[(x, -100.), (x, 100.)]) };
        scene
            .areas
            .push(Area { kind: AreaKind::Water, rings: vec![line(&[(-120., -120.), (-80., -120.), (-80., -90.), (-120., -90.)]), line(&[(-22., -100.), (-2., -100.), (-2., 100.), (-22., 100.)])] });
        scene.roads.push(street(-30.));
        assert!(fixture(scene.clone(), 0.).scene.quays.edges.is_empty());
        scene.roads.push(street(9.));
        let world = fixture(scene.clone(), 0.);
        let edges = &world.scene.quays.edges;
        assert!(edges.len() > 50);
        assert!(edges.iter().all(|e| (e.a.0 + 2.).abs() < 0.05 && e.wet.0 < -0.99 && e.rail));
        let chunk = world.chunk(-1, 0);
        assert!(!chunk.water.is_empty());
        assert_eq!(chunk.water_colors.len(), chunk.water.len());
        assert!(chunk.water.chunks_exact(3).all(|p| p[0] <= -1.99 && p[1] < 100.));
        assert!(edges.iter().all(|e| e.water.iter().all(|&y| (y - 99.5).abs() < 0.01)));
        let mut setback = scene.clone();
        let path = line(&[(3., -90.), (3., 90.)]);
        setback.infrastructure[0].line = path.clone();
        setback.roads.push(Road { kind: RoadKind::Footway, oneway: false, bicycle: None, line: path });
        let setback_world = fixture(setback, 0.);
        let middle: Vec<_> = setback_world.scene.quays.edges.iter().filter(|e| e.a.1.abs() < 40.).collect();
        assert!(!middle.is_empty() && middle.iter().all(|edge| edge.apron[0].0 - edge.a.0 > 4. && edge.rail));
        assert!(setback_world.scene.quays.covers_verge((1.8, 0.)));
        assert!(!setback_world.scene.quays.covers_verge((3.0, 0.)));
        let mut partial = scene.clone();
        partial.infrastructure.push(Infrastructure { kind: Kind::Railing, layer: 0, line: line(&[(-2., -70.), (-2., -40.)]) });
        let marked = fixture(partial, 0.);
        assert!(marked.scene.quays.edges.iter().any(|e| e.rail));
        assert!(marked.scene.quays.edges.iter().filter(|e| e.a.1.abs() < 20.).all(|e| !e.rail));
        scene.infrastructure[0].line = line(&[(0., -3.), (0., 3.)]);
        assert!(fixture(scene, 0.).scene.quays.edges.is_empty());
    }

    #[test]
    fn both_paved_banks_keep_their_own_walks_and_guard_openings() {
        let road = |kind, x| Road { kind, oneway: false, bicycle: None, line: line(&[(x, -100.), (x, 100.)]) };
        let mut scene = Scenery::default();
        scene.waterways.push(Waterway { kind: WaterwayKind::River, line: line(&[(-12., -100.), (-12., 100.)]) });
        scene.roads = vec![road(RoadKind::Main, 10.), road(RoadKind::Main, -30.), road(RoadKind::Footway, 3.), road(RoadKind::Footway, -24.)];
        // An untagged stair landing is nearer to the water than the through sidewalk.
        scene.roads.push(Road { kind: RoadKind::Steps, oneway: false, bicycle: None, line: line(&[(-0.5, 0.), (-0.5, 12.)]) });
        scene.roads.push(Road { kind: RoadKind::Footway, oneway: false, bicycle: None, line: line(&[(3., 0.), (-0.5, 0.)]) });
        scene.roads.push(Road { kind: RoadKind::Footway, oneway: false, bicycle: None, line: line(&[(-0.5, 12.), (-0.5, 17.)]) });
        for x in [3., -24.] {
            scene.infrastructure.push(Infrastructure { kind: Kind::Sidewalk, layer: 0, line: line(&[(x, -100.), (x, 100.)]) });
        }
        let world = fixture(scene, 0.);
        let quays = &world.scene.quays;
        for (x, normal) in [(-2., -1.), (-22., 1.)] {
            let bank: Vec<_> = quays.edges.iter().filter(|e| (e.a.0 - x).abs() < 0.05 && e.a.1.abs() < 70.).collect();
            assert!(bank.len() > 48);
            assert!(bank.iter().all(|e| e.wet.0 * normal > 0.99));
            assert!(bank.iter().filter(|e| e.a.1.abs() > 10.).all(|e| e.rail));
            assert_eq!(bank.iter().any(|e| !e.rail), normal < 0.);
        }
        for z in -20..=20 {
            assert!(quays.covers_verge((2., f64::from(z))), "gap near landing {z}");
            assert!(!quays.covers_verge((3., f64::from(z))));
        }
        // Both endpoints of the shore edge lie in the neighbouring chunk.
        let mut clips = vec![];
        quays.clip_land(0, 0, &mut clips);
        assert!(clips.iter().any(|p| super::super::pavement::contains(p, (1., 13.))));
    }

    #[test]
    fn a_reversed_corner_keeps_its_railing_and_an_open_crossing() {
        let mut scene = Scenery::default();
        scene.areas.push(Area { kind: AreaKind::Water, rings: vec![line(&[(-40., 40.), (20., 40.), (20., -40.), (-40., -40.)])] });
        scene.infrastructure.push(Infrastructure { kind: Kind::RetainingWall, layer: 0, line: line(&[(20., -40.), (20., 40.), (-40., 40.)]) });
        scene.infrastructure.push(Infrastructure { kind: Kind::Railing, layer: 0, line: line(&[(20., -30.), (20., 30.)]) });
        let world = fixture(scene, 0.);
        let edges = &world.scene.quays.edges;
        assert!(edges.iter().any(|e| e.wet.0 < -0.99 && e.rail));
        assert!(edges.iter().any(|e| e.wet.1 < -0.99 && !e.rail));
        assert!(edges.iter().all(|e| to_segment((0., 40.), e.a, e.b) > 1.0));
        let mut mesh = TriMesh::default();
        world.scene.quays.draw(&mut mesh);
        assert!(mesh.positions.chunks_exact(3).any(|p| p[1] > 100.95));
        assert!(mesh.positions.iter().all(|v| v.is_finite()));
    }
}
