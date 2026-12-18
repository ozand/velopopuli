//! Short decorative runs beside homes, independent of mapped ownership.
//! Keep the middle of the approach open and never join neighbouring runs.
use super::{
    fields,
    height::hash2,
    scenery::{nearest_on_segment, to_segment},
    RoadKind, TriMesh, World, CHUNK, TREE_FLOATS,
};

type Point = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Section(pub(super) Point, pub(super) Point);

impl Section {
    pub(super) fn near(&self, at: Point, margin: f64) -> bool {
        to_segment(at, self.0, self.1) <= margin
    }
}

pub(super) fn draw(world: &World, (cx, cz): (i32, i32), plants: &[(u8, [f32; TREE_FLOATS])], mesh: &mut TriMesh, ground: impl Fn(f64, f64) -> Option<f64>) -> Vec<Section> {
    let scene = &world.scene;
    let mut placed: Vec<Section> = Vec::new();
    // Choose the owner before trying either side of the entrance. Otherwise
    // chunks on opposite sides of a seam could each emit a different run.
    let mut homes: Vec<_> = world
        .buildings
        .homes_near(cx, cz)
        .filter(|&((x, z), _)| (x / CHUNK).floor() as i32 == cx && (z / CHUNK).floor() as i32 == cz && (world.buildings.village_at((x, z)) || scene.allotments.at(x, z)))
        .collect();
    if homes.is_empty() {
        return placed;
    }
    homes.sort_by(|&(a, _), &(b, _)| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let roads = scene.roads_in(cx, cz);
    let streets: Vec<_> = roads.clone().filter(|s| !s.cap && !s.casing && s.kind == RoadKind::Minor).collect();
    if streets.is_empty() {
        return placed;
    }
    let inside = |v: f64, k: i32| (2. ..CHUNK - 2.).contains(&(v - k as f64 * CHUNK));
    for (house, radius) in homes.into_iter().take(96) {
        if placed.len() >= 24 {
            break;
        }
        let (x, z) = house;
        let seed = hash2(x.floor() as i32, z.floor() as i32);
        if seed < 0.14 || scene.near_mapped_boundary(x, z) {
            continue;
        }
        let Some((dist, foot, road)) = streets
            .iter()
            .map(|s| {
                let p = nearest_on_segment(house, s.a, s.b);
                ((p.0 - x).hypot(p.1 - z), p, s)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
        else {
            continue;
        };
        let inset = (road.half + 5. + 4. * seed).max(10.);
        if dist < inset + radius + 1. || dist > radius + 29. {
            continue;
        }
        let normal = ((x - foot.0) / dist, (z - foot.1) / dist);
        let (dx, dz) = (road.b.0 - road.a.0, road.b.1 - road.a.1);
        // Reject points projected onto a street end instead of a frontage.
        if dx.hypot(dz) < 0.01 || (dx * normal.0 + dz * normal.1).abs() > 0.15 * dx.hypot(dz) {
            continue;
        }
        let sign = if seed < 0.6 { 1. } else { -1. };
        // One side only. Try the other side if a hedge or path occupies it.
        for side in [sign, -sign] {
            let at = |i: usize| {
                let along = side * (4. + i as f64 * (0.7 + 0.45 * seed));
                (foot.0 + inset * normal.0 - along * normal.1, foot.1 + inset * normal.1 + along * normal.0)
            };
            let run = Section(at(0), at(6));
            if [run.0, run.1].iter().any(|&(u, v)| !inside(u, cx) || !inside(v, cz) || scene.near_mapped_boundary(u, v)) {
                continue;
            }
            if plants.iter().any(|(_, t)| run.near((t[0] as f64, t[2] as f64), 1.35)) {
                continue;
            }
            let mut ys = [0.; 7];
            let clear = (0..=6).all(|i| {
                let p @ (u, v) = at(i);
                if scene.park.at(u, v)
                    || scene.forest.at(u, v)
                    || scene.industrial.at(u, v)
                    || scene.water.at(u, v)
                    || scene.paving.contains(p)
                    || scene.near_gate(u, v, 4.)
                    || scene.objects.near(p, 3.5)
                    || world.buildings.near(u, v, 1.0)
                    || placed.iter().any(|r| r.near(p, 3.5))
                    || roads.clone().any(|s| !s.casing && to_segment(p, s.a, s.b) < s.half + 3.)
                    || scene.beside_route(&world.route, p).is_some_and(|k| k.d < k.half + 3.)
                {
                    return false;
                }
                let Some(y) = ground(u, v) else {
                    return false;
                };
                ys[i] = y;
                i == 0 || (ys[i] - ys[i - 1]).abs() < 0.35
            });
            if clear {
                fields::draw_front(mesh, &[run.0, at(3), run.1], &[ys[0], ys[3], ys[6]], seed);
                placed.push(run);
                break;
            }
        }
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpx::{build_route, RawPoint},
        world::{Area, AreaKind, Boundary, BuildingUse, Footprint, Label, MappedBoundary, Road, Scenery},
    };
    use std::sync::Arc;

    fn geo(r: &crate::gpx::Route, x: f64, z: f64) -> [f64; 2] {
        let (lat, lon) = r.to_lat_lon(x, z);
        [lat, lon]
    }

    fn row() -> (Arc<crate::gpx::Route>, Scenery, Vec<Footprint>) {
        let r = Arc::new(build_route("row", &[-0.005, 0.005].map(|lon| RawPoint { lat: 0., lon, ele: Some(100.) })).unwrap());
        let street = Road { kind: RoadKind::Minor, oneway: false, bicycle: None, line: vec![geo(&r, -50., 50.), geo(&r, 550., 50.)] };
        let s = Scenery { roads: vec![street], labels: vec![Label { kind: "village".into(), name: String::new(), at: geo(&r, 80., 70.) }], ..Default::default() };
        let homes = (0..16)
            .map(|i| {
                let x = 20. + i as f64 * 28.;
                Footprint {
                    id: i,
                    use_kind: BuildingUse::Home,
                    height: 6.5,
                    ring: vec![geo(&r, x - 4., 71.), geo(&r, x + 4., 71.), geo(&r, x + 4., 79.), geo(&r, x - 4., 79.), geo(&r, x - 4., 71.)],
                    ..Default::default()
                }
            })
            .collect();
        (r, s, homes)
    }

    #[test]
    fn short_frontages_repeat_and_clear_existing_access_and_plants() {
        let (r, mut s, mut homes) = row();
        let generate = |s: &Scenery, homes: &[Footprint], cx, plants: &[(u8, [f32; TREE_FLOATS])]| {
            let world = World::with_map_course(r.clone(), None, 0., Some(s), homes, true);
            let mut mesh = TriMesh::default();
            let runs = draw(&world, (cx, 0), plants, &mut mesh, |_, _| Some(100.));
            assert_eq!(runs.is_empty(), mesh.positions.is_empty());
            assert!(mesh.positions.iter().all(|n| n.is_finite()));
            runs
        };
        let runs = generate(&s, &homes, 0, &[]);
        assert!(!runs.is_empty());
        for run in &runs {
            for i in 0..8 {
                assert!(!run.near((20. + i as f64 * 28., run.0 .1), 3.9));
            }
            assert!((4.0..7.).contains(&(run.0 .0 - run.1 .0).abs()));
            assert!((0. ..CHUNK).contains(&run.0 .0) && (0. ..CHUNK).contains(&run.1 .0));
        }
        let adjacent = generate(&s, &homes, 1, &[]);
        assert!(adjacent.iter().all(|v| v.0 .0 > CHUNK && v.1 .0 > CHUNK));
        homes.reverse();
        s.roads[0].line.reverse();
        let reversed = generate(&s, &homes, 0, &[]);
        assert_eq!(runs.len(), reversed.len());
        for (a, b) in runs.iter().zip(reversed) {
            assert!(a.near(b.0, 0.001) && a.near(b.1, 0.001));
        }
        let p = runs[0].0;
        let plants = [(0, [p.0 as f32, 0., p.1 as f32, 0., 1., 1., 0., 1.])];
        assert!(generate(&s, &homes, 0, &plants).iter().all(|v| !v.near(p, 1.3)));
        for kind in [RoadKind::Service, RoadKind::Footway, RoadKind::Cycleway] {
            let mut access = s.clone();
            access.roads.push(Road { kind, oneway: false, bicycle: None, line: vec![geo(&r, p.0, 45.), geo(&r, p.0, 87.)] });
            assert!(generate(&access, &homes, 0, &[]).iter().all(|v| !v.near(p, 3.)));
        }
        s.boundaries.push(MappedBoundary { kind: Boundary::Fence, line: vec![geo(&r, -5., 62.), geo(&r, 250., 62.)], detail: Default::default() });
        assert!(generate(&s, &homes, 0, &[]).is_empty());
    }

    #[test]
    fn a_home_on_a_seam_has_at_most_one_frontage() {
        let (r, s, homes) = row();
        let mut placed = 0;
        for z in 70..90 {
            let at = |dx, dz| geo(&r, CHUNK + 0.2 + dx, z as f64 + dz);
            let mut home = homes[0].clone();
            home.ring = vec![at(-4., -4.), at(4., -4.), at(4., 4.), at(-4., 4.), at(-4., -4.)];
            let world = World::with_map_course(r.clone(), None, 0., Some(&s), &[home], true);
            let n: usize = (0..=1).map(|x| draw(&world, (x, 0), &[], &mut TriMesh::default(), |_, _| Some(100.)).len()).sum();
            assert!(n <= 1);
            placed += n;
        }
        assert!(placed > 0);
    }

    #[test]
    fn no_estimated_enclosures_on_urban_or_public_ground() {
        let (r, mut s, homes) = row();
        let none = |s: &Scenery| {
            let world = World::with_map_course(r.clone(), None, 0., Some(s), &homes, true);
            assert!(draw(&world, (0, 0), &[], &mut TriMesh::default(), |_, _| Some(100.)).is_empty());
        };
        for kind in [AreaKind::Park, AreaKind::Water, AreaKind::Industrial, AreaKind::Forest] {
            let mut area = s.clone();
            area.areas.push(Area { kind, rings: vec![vec![geo(&r, -50., 20.), geo(&r, 300., 20.), geo(&r, 300., 110.), geo(&r, -50., 110.), geo(&r, -50., 20.)]] });
            none(&area);
        }
        s.labels.clear();
        none(&s);
    }
}
