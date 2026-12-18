//! Correct broad DEM crests only where a river and an adjoining urban road
//! show the same obstruction. Keep the two banks independent.
use super::{height::smoothstep, scenery::nearest_on_segment, water_levels::WaterLevels, RoadKind, Scene, CELLS, CHUNK};
use std::collections::HashMap;

type Point = (f64, f64);
const GRID: f64 = CHUNK / CELLS as f64;

#[derive(Default)]
pub(super) struct Riverfront {
    // Metres to remove, on the same global lattice used by adjacent chunks.
    drops: HashMap<(i32, i32), f64>,
}

fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

// A steady climb has no lower ground on its uphill side. Only remove a
// crest supported by lower samples in BOTH directions on the same reach.
fn crest(samples: &[(f64, f64)], i: usize) -> f64 {
    let (at, h) = samples[i];
    let near = |s: &(f64, f64)| (s.0 - at).abs() <= 500.;
    let lowest = |a: &&(f64, f64), b: &&(f64, f64)| a.1.total_cmp(&b.1);
    let Some(&(x0, h0)) = samples[..i].iter().rev().take_while(|s| near(s)).min_by(lowest) else { return 0. };
    let Some(&(x1, h1)) = samples[i + 1..].iter().take_while(|s| near(s)).min_by(lowest) else { return 0. };
    if h <= h0.max(h1) || x1 <= x0 {
        return 0.;
    }
    // Interpolate the grade between the lower approaches, limiting the
    // adjustment on asymmetric hills near an endpoint.
    let chord = h0 + (h1 - h0) * (at - x0) / (x1 - x0);
    (h - chord).min(1.5 * (h - h0.max(h1)))
}

impl Riverfront {
    pub(super) fn new(levels: &WaterLevels, scene: &Scene, ground: impl Fn(Point) -> f64) -> Self {
        let mut out = Self::default();
        for reach in levels.reaches() {
            if reach.len() < 3 {
                continue;
            }
            let mut along = 0.;
            let mut channel = Vec::new();
            for (i, &(p, _)) in reach.iter().enumerate() {
                if i > 0 {
                    along += distance(p, reach[i - 1].0);
                }
                channel.push((along, ground(p)));
            }
            if along < 120. {
                continue;
            }
            for side in [-1., 1.] {
                let mut samples = Vec::new();
                let mut streets = Vec::new();
                for (i, &(p, water)) in reach.iter().enumerate() {
                    if !levels.banks.contains(p) {
                        continue;
                    }
                    let (a, b) = (reach[i.saturating_sub(1)].0, reach[(i + 1).min(reach.len() - 1)].0);
                    let len = distance(a, b).max(0.001);
                    let (u, v) = ((b.0 - a.0) / len, (b.1 - a.1) / len);
                    let (cx, cz) = ((p.0 / CHUNK).floor() as i32, (p.1 / CHUNK).floor() as i32);
                    let mut nearest = None;
                    let mut best = 45.;
                    for s in scene.roads_in(cx, cz).filter(|s| !s.casing && !s.cap && matches!(s.kind, RoadKind::Main | RoadKind::Minor | RoadKind::Major)) {
                        let q = nearest_on_segment(p, s.a, s.b);
                        let d = distance(p, q);
                        if d >= best || side * ((q.1 - p.1) * u - (q.0 - p.0) * v) < 0.94 * d {
                            continue;
                        }
                        if ((s.b.0 - s.a.0) * u + (s.b.1 - s.a.1) * v).abs() < 0.90 * distance(s.a, s.b) {
                            continue;
                        }
                        if levels.banks.contains(q) {
                            continue;
                        }
                        best = d;
                        nearest = Some(q);
                    }
                    if let Some(q) = nearest {
                        samples.push((channel[i].0, ground(q)));
                        streets.push((i, q, water));
                    }
                }
                for (j, &(i, q, water)) in streets.iter().enumerate() {
                    let (at, h) = samples[j];
                    // Require a sustained street, not a single crossing or a bend.
                    if j < 2 || j + 2 >= samples.len() || at - samples[j - 2].0 > 50. || samples[j + 2].0 - at > 50. {
                        continue;
                    }
                    // The crest must be present in the river DEM too. Leave
                    // room above the fitted water and limit the correction
                    // to the scale of the shared terrain error.
                    let excess = crest(&channel, i);
                    let correction = crest(&samples, j).min((h - water - 2.0).max(0.)).min(1.5 * excess) * smoothstep(0.4, 1.5, excess);
                    if correction < 0.01 {
                        continue;
                    }
                    let p = reach[i].0;
                    let (x, z) = ((q.0 / GRID).round() as i32, (q.1 / GRID).round() as i32);
                    for ix in x - 5..=x + 5 {
                        for iz in z - 5..=z + 5 {
                            let t = (ix as f64 * GRID, iz as f64 * GRID);
                            if (t.0 - p.0) * (q.0 - p.0) + (t.1 - p.1) * (q.1 - p.1) <= 0. {
                                continue;
                            }
                            let influence = 1. - smoothstep(15., 50., distance(q, t));
                            if influence <= 0. {
                                continue;
                            }
                            let local = ground(t);
                            let delta = (local - (h - correction)).clamp(0., correction + 0.5) * influence;
                            if delta == 0. {
                                continue;
                            }
                            let value = out.drops.entry((ix, iz)).or_default();
                            *value = value.max(delta);
                        }
                    }
                }
            }
        }
        out
    }

    pub(super) fn correction(&self, x: f64, z: f64) -> f64 {
        if self.drops.is_empty() {
            return 0.;
        }
        let (x, z) = (x / GRID, z / GRID);
        let (i, j) = (x.floor() as i32, z.floor() as i32);
        let row = |k| {
            let at = |ix| self.drops.get(&(ix, k)).copied().unwrap_or_default();
            let t = x - i as f64;
            at(i) * (1. - t) + at(i + 1) * t
        };
        let t = z - j as f64;
        row(j) * (1. - t) + row(j + 1) * t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::{Area, AreaKind, Dem, Road, Scenery, Waterway, WaterwayKind, World};
    use std::sync::Arc;

    #[test]
    fn lower_approaches_are_required_on_both_sides() {
        for slope in [-0.06, 0., 0.06] {
            let samples: Vec<_> = (0..60).map(|i| (i as f64 * 10., 110. + slope * 10. * i as f64)).collect();
            for i in 0..samples.len() {
                assert_eq!(crest(&samples, i), 0.);
            }
        }
    }

    #[test]
    fn both_streets_keep_their_own_bank_grade_and_an_unrelated_hill_survives() {
        let r = Arc::new(build_route("riverfront", &[7., 7.02].map(|lon| RawPoint { lat: 45., lon, ele: Some(100.) })).unwrap());
        let geo = |(x, z): Point| {
            let (lat, lon) = r.to_lat_lon(x, z);
            [lat, lon]
        };
        let line = |z| vec![geo((-500., z)), geo((500., z))];
        let roads = [-25., 25.].into_iter().map(|z| Road { kind: RoadKind::Main, line: line(z), oneway: false, bicycle: None }).collect();
        let outline = [(-500., -12.), (500., -12.), (500., 12.), (-500., 12.)].map(geo).to_vec();
        let scene = Scenery { roads, areas: vec![Area { kind: AreaKind::Water, rings: vec![outline] }], waterways: vec![Waterway { kind: WaterwayKind::River, line: line(0.) }], ..Default::default() };
        let world = World::with_map_course(r.clone(), Some(Dem::default()), 0., Some(&scene), &[], true);
        let hill = |(x, z): Point| {
            100. + if z > 10. {
                6.
            } else if z < -10. {
                3.
            } else {
                0.
            } + if x.abs() < 90. { 8. } else { 0. }
        };
        let banks = Riverfront::new(&world.water_levels, &world.scene, hill);
        for z in [-25., 25.] {
            assert!((banks.correction(0., z) - 8.).abs() < 0.1);
            assert_eq!(banks.correction(300., z), 0.);
        }
        assert_eq!(banks.correction(0., 125.), 0.);
        let original = Riverfront::new(&world.water_levels, &world.scene, |p| if p.1.abs() < 10. { 100. } else { hill(p) });
        assert!(original.drops.is_empty());
        assert_eq!(r.ele[0], 100.);
    }
}
