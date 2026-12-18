//! Conservative infill in mapped parks and gaps in street planting.
//! Never extrapolate a row along an untagged stretch of bare pavement.

pub(super) mod gardens;
pub(super) mod grass;

use super::{
    height::hash2,
    scenery::{to_segment, RoadStrip},
    RoadKind, Scene, BROADLEAF, BUSH, CELLS, CHUNK, TREE_FLOATS,
};

type Point = (f64, f64);

fn street(s: &RoadStrip) -> bool {
    !s.cap && !s.casing && matches!(s.kind, RoadKind::Main | RoadKind::Minor)
}

/// Do not let the generic rural scatter undo a deliberately open urban verge.
pub(super) fn managed(scene: &Scene, chunk: (i32, i32), p: Point) -> bool {
    scene.park.at(p.0, p.1) || scene.grass.at(p.0, p.1) || scene.roads_in(chunk.0, chunk.1).any(|s| street(s) && to_segment(p, s.a, s.b) < s.half + 10.)
}

fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Fill only an isolated gap bracketed by surveyed trees on the same side of
/// a street. A perpendicular line crossing the street is never a verge.
fn gap(a: Point, b: Point, s: &RoadStrip) -> bool {
    let (dx, dz) = (s.b.0 - s.a.0, s.b.1 - s.a.1);
    let len = dx.hypot(dz).max(0.01);
    let side = |p: Point| ((p.0 - s.a.0) * dz - (p.1 - s.a.1) * dx) / len;
    (side(a) - side(b)).abs() < 2. && side(a).abs() > s.half + 1.5 && side(b).abs() > s.half + 1.5
}

pub(super) fn fill(scene: &Scene, (cx, cz): (i32, i32), ground: impl Fn(f64, f64) -> Option<f64>, planted: &mut Vec<(u8, [f32; TREE_FLOATS])>) {
    let green = scene.park.touches(cx, cz) || scene.grass.touches(cx, cz);
    let streets: Vec<_> = scene.roads_in(cx, cz).filter(|s| street(s)).collect();
    if !green && streets.is_empty() {
        return;
    }
    let x0 = cx as f64 * CHUNK;
    let z0 = cz as f64 * CHUNK;
    let surveyed: Vec<_> = (cx - 1..=cx + 1)
        .flat_map(|x| (cz - 1..=cz + 1).flat_map(move |z| scene.objects.trees_in((x, z))))
        .filter(|&(x, z)| (x0 - 20. ..=x0 + CHUNK + 20.).contains(&x) && (z0 - 20. ..=z0 + CHUNK + 20.).contains(&z))
        .collect();
    let mut extra = Vec::new();
    let mut count = 0;
    let mut add = |p: Point, shrub: bool| {
        let (x, z) = p;
        if scene.water.at(x, z) || scene.forest.at(x, z) || (!shrub && count >= 16) || extra.len() >= 120 {
            return;
        }
        let spacing = if shrub { 3.5 } else { 9. };
        if surveyed.iter().chain(&extra).any(|&a| distance(p, a) < spacing) {
            return;
        }
        let Some(y) = ground(x, z) else { return };
        let r = hash2((x * 10.).round() as i32, (z * 10.).round() as i32);
        let (kind, w, h) = if shrub { (BUSH, 0.55 + 0.32 * r, 0.38 + 0.34 * r) } else { (BROADLEAF, 0.72 + 0.19 * r, 0.82 + 0.25 * r) };
        planted.push((kind, [x as f32, (y - 0.1) as f32, z as f32, (r * std::f64::consts::TAU) as f32, w as f32, h as f32, kind as f32, (0.86 + r * 0.22) as f32]));
        extra.push(p);
        if !shrub {
            count += 1;
        }
    };
    // Use the nearest edge across all segments. The end of a neighbouring
    // segment can be metres away even for a point right on the carriageway.
    let verge = |p| streets.iter().map(|&s| (to_segment(p, s.a, s.b) - s.half, s)).min_by(|a, b| a.0.total_cmp(&b.0)).filter(|(d, _)| (2.5..=8.5).contains(d)).map(|(_, s)| s);
    // Densely surveyed blocks already have their own canopy. Bound the pair
    // search even in a forest individually mapped with hundreds of nodes.
    if !streets.is_empty() && surveyed.len() <= 64 {
        for (i, &a) in surveyed.iter().enumerate() {
            for &b in &surveyed[i + 1..] {
                if !(19.0..=32.0).contains(&distance(a, b)) {
                    continue;
                }
                let p = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
                if (x0..x0 + CHUNK).contains(&p.0) && (z0..z0 + CHUNK).contains(&p.1) && verge(p).is_some_and(|s| gap(a, b, s)) {
                    add(p, false);
                }
            }
        }
    }
    if !green {
        return;
    }
    // Sample the actual mask lattice. A park boundary alone is not evidence
    // of vegetation on a paved plaza. Only plant understory on grass or near trees.
    let cell = CHUNK / CELLS as f64;
    for j in 0..CELLS as i32 {
        for i in 0..CELLS as i32 {
            let (u, v) = (cx * CELLS as i32 + i, cz * CELLS as i32 + j);
            let grass = scene.grass.get(u, v);
            let park = scene.park.get(u, v);
            if !grass && !park {
                continue;
            }
            let p = (u as f64 * cell, v as f64 * cell);
            let sample = hash2(u, v);
            if grass && sample < 0.44 && surveyed.len() <= 64 && verge(p).is_some() {
                add(p, false);
            } else if park && sample < 0.25 && (grass || surveyed.iter().any(|&a| distance(p, a) < 14.) || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dz)| scene.forest.get(u + dx, v + dz)))
            {
                add(p, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpx::{build_route, RawPoint, Route},
        world::{parse_way_details, Area, AreaKind, Footprint, Road, Scenery, World},
    };
    use std::sync::Arc;

    fn route() -> Arc<Route> {
        Arc::new(build_route("green street", &[7., 7.01].map(|lon| RawPoint { lat: 45., lon, ele: Some(110.) })).unwrap())
    }

    fn geo(r: &Route, x: f64, z: f64) -> [f64; 2] {
        let (lat, lon) = r.to_lat_lon(x, z);
        [lat, lon]
    }

    fn rect(r: &Route, a: Point, b: Point) -> Vec<[f64; 2]> {
        vec![geo(r, a.0, a.1), geo(r, b.0, a.1), geo(r, b.0, b.1), geo(r, a.0, b.1), geo(r, a.0, a.1)]
    }

    fn street_scene(r: &Route, xs: &[f64]) -> Scenery {
        let elements: Vec<_> = xs
            .iter()
            .map(|&x| {
                let [lat, lon] = geo(r, x, 60.);
                serde_json::json!({"lat":lat,"lon":lon,"tags":{"natural":"tree"}})
            })
            .collect();
        let objects = parse_way_details(&serde_json::json!({"elements":elements}).to_string()).unwrap().objects;
        let road = Road { kind: RoadKind::Minor, oneway: false, bicycle: None, line: vec![geo(r, -80., 50.), geo(r, 300., 50.)] };
        Scenery { roads: vec![road], objects, ..Default::default() }
    }

    #[test]
    fn only_a_sparse_bracketed_verge_gets_a_tree_even_across_chunks() {
        let r = route();
        let added = |xs: &[f64], cx| {
            let scene = Scene::for_course(&r, &street_scene(&r, xs), true);
            let mut out = Vec::new();
            fill(&scene, (cx, 0), |_, _| Some(0.), &mut out);
            out
        };
        assert!(added(&[], 0).is_empty());
        assert!(added(&[30.], 0).is_empty());
        assert!(added(&[30., 42., 54., 66.], 0).is_empty());
        let sparse = added(&[225., 249.], 0);
        assert_eq!(sparse.len(), 1);
        assert_eq!(sparse[0].0, BROADLEAF);
        assert!((sparse[0].1[0] - 237.).abs() < 0.01);
        assert!(added(&[225., 249.], 1).is_empty());
    }

    #[test]
    fn park_infill_is_low_bounded_deterministic_and_clear_of_paths_houses_and_water() {
        let r = route();
        let bounds = rect(&r, (-10., -10.), (250., 250.));
        let mut scenery = Scenery::default();
        scenery.areas.push(Area { kind: AreaKind::Park, rings: vec![bounds.clone()] });
        let empty = World::with_map_course(r.clone(), None, 0., Some(&scenery), &[], true);
        assert!(empty.chunk(0, 0).trees.is_empty());
        scenery.areas.push(Area { kind: AreaKind::Grass, rings: vec![bounds] });
        scenery.areas.push(Area { kind: AreaKind::Water, rings: vec![rect(&r, (-5., 20.), (80., 225.))] });
        scenery.roads.push(Road { kind: RoadKind::Cycleway, oneway: false, bicycle: None, line: vec![geo(&r, 140., -30.), geo(&r, 140., 270.)] });
        let house = Footprint { height: 9., ring: rect(&r, (160., 100.), (220., 200.)), ..Default::default() };
        let world = World::with_map_course(r.clone(), None, 0., Some(&scenery), &[house], true);
        let chunk = world.chunk(0, 0);
        assert_eq!(world.chunk(0, 0).trees, chunk.trees);
        assert!((10..=120).contains(&(chunk.trees.len() / TREE_FLOATS)));
        for t in chunk.trees.chunks_exact(TREE_FLOATS) {
            assert_eq!(t[6], BUSH as f32);
            assert!(t[5] < 0.75);
            assert!((t[0] - 140.).abs() >= 2.8);
            assert!(t[2] >= 8.);
            assert!(!world.scene.water.at(t[0] as f64, t[2] as f64));
            assert!(!world.buildings.covers(t[0] as f64, t[2] as f64));
        }
    }

    #[test]
    fn wooded_parks_vary_height_without_increasing_the_forest_budget() {
        let r = route();
        let bounds = rect(&r, (-10., -10.), (250., 250.));
        let mut s = Scenery::default();
        s.areas.push(Area { kind: AreaKind::Forest, rings: vec![bounds.clone()] });
        let vegetation = |s: &Scenery| World::with_map_course(r.clone(), None, 0., Some(s), &[], true).chunk(0, 0).trees;
        let woods = vegetation(&s);
        s.areas.push(Area { kind: AreaKind::Park, rings: vec![bounds] });
        let park = vegetation(&s);
        let low = |a: &[f32]| a.chunks_exact(TREE_FLOATS).filter(|v| v[6] == BUSH as f32 && v[5] < 0.73).count();
        assert_eq!(woods.len(), park.len());
        assert!(low(&park) > low(&woods) + 100);
    }

    #[test]
    fn grass_verges_have_a_hard_tree_budget_and_respect_occupied_ground() {
        let r = route();
        let mut s = street_scene(&r, &[]);
        s.areas.push(Area { kind: AreaKind::Grass, rings: vec![rect(&r, (-5., -5.), (245., 245.))] });
        let scene = Scene::for_course(&r, &s, true);
        let mut trees = Vec::new();
        fill(&scene, (0, 0), |x, _| (x >= 40.).then_some(0.), &mut trees);
        assert!((1..=16).contains(&trees.len()));
        for (kind, t) in trees {
            assert_eq!(kind, BROADLEAF);
            assert!(t[0] >= 40. && (t[2] - 50.).abs() >= 5.5 && (t[2] - 50.).abs() < 12.);
        }
    }

    fn cottages(r: &Route) -> Vec<Footprint> {
        (0..13)
            .map(|i| {
                let x = 20. + i as f64 * 27.;
                Footprint { id: i, use_kind: crate::world::BuildingUse::Home, height: 6.5, ring: rect(r, (x - 5., 70.), (x + 5., 82.)), ..Default::default() }
            })
            .collect()
    }

    #[test]
    fn home_gardens_repeat_across_chunks_without_occupying_water_or_access() {
        let r = route();
        let homes = cottages(&r);
        let mut s = street_scene(&r, &[80.]);
        s.roads.push(Road { kind: RoadKind::Service, oneway: false, bicycle: None, line: vec![geo(&r, 110., 30.), geo(&r, 110., 130.)] });
        s.areas.push(Area { kind: AreaKind::Water, rings: vec![rect(&r, (150., 55.), (200., 120.))] });
        let world = World::with_map_course(r.clone(), None, 0., Some(&s), &homes, true);
        let mut reverse = homes.clone();
        reverse.reverse();
        let other = World::with_map_course(r.clone(), None, 0., Some(&s), &reverse, true);
        let mut points = std::collections::HashSet::new();
        for cx in [0, 1] {
            let trees = world.chunk(cx, 0).trees;
            assert_eq!(trees, other.chunk(cx, 0).trees);
            for t in trees.chunks_exact(TREE_FLOATS) {
                let (x, z) = (t[0] as f64, t[2] as f64);
                assert!(x >= cx as f64 * CHUNK && x < (cx + 1) as f64 * CHUNK);
                assert!(points.insert((t[0].to_bits(), t[2].to_bits())));
                assert!(!world.buildings.covers(x, z) && !world.scene.water.at(x, z), "position {x} {z} building={} water={}", world.buildings.covers(x, z), world.scene.water.at(x, z));
                assert!(to_segment((x, z), (110., 30.), (110., 130.)) >= 3.);
            }
        }
        assert!(points.len() > 20);
        assert!(world.buildings.yard_at(238., 80.).is_some());
        assert!(world.buildings.yard_at(242., 80.).is_some());
    }

    #[test]
    fn hedge_groups_need_an_open_frontage_and_leave_room_at_a_drive() {
        let r = route();
        let homes = cottages(&r);
        let mut s = street_scene(&r, &[]);
        s.roads.push(Road { kind: RoadKind::Service, oneway: false, bicycle: None, line: vec![geo(&r, 80., 40.), geo(&r, 80., 110.)] });
        let runs = |s: &Scenery, homes: &[Footprint]| {
            let world = World::with_map_course(r.clone(), None, 0., Some(s), homes, true);
            let mut out = Vec::new();
            gardens::fill(&world.scene, &world.buildings, (0, 0), crate::world::TreeClimate { lat: 45., tree_line: 1700. }, |_, _| Some(0.), &mut out);
            assert!(out.len() <= 210);
            out.windows(2)
                .filter_map(|pair| {
                    let p = (pair[0].1[0] as f64, pair[0].1[2] as f64);
                    let q = (pair[1].1[0] as f64, pair[1].1[2] as f64);
                    (pair[0].0 == BUSH && pair[1].0 == BUSH && distance(p, q) < 1.5).then_some(p)
                })
                .collect::<Vec<_>>()
        };
        let open = runs(&s, &homes);
        assert!(!open.is_empty());
        assert!(open.iter().all(|&(x, z)| (x - 80.).abs() > 4.5 && z > 55.));
        assert!(runs(&s, &[]).is_empty());
        s.boundaries.push(crate::world::MappedBoundary { kind: crate::world::Boundary::Fence, line: vec![geo(&r, 0., 65.), geo(&r, 250., 65.)], detail: Default::default() });
        assert!(runs(&s, &homes).is_empty());
    }

    #[test]
    fn residential_land_alone_does_not_invent_an_urban_garden() {
        let r = route();
        let mut s = Scenery::default();
        s.areas.push(Area { kind: AreaKind::Residential, rings: vec![rect(&r, (-20., 0.), (250., 240.))] });
        let flats = Footprint { use_kind: crate::world::BuildingUse::Apartments, height: 16., levels: Some(5), ring: rect(&r, (90., 80.), (130., 110.)), ..Default::default() };
        let count = |s: &Scenery| {
            let world = World::with_map_course(r.clone(), None, 0., Some(s), std::slice::from_ref(&flats), true);
            let mut out = Vec::new();
            gardens::fill(&world.scene, &world.buildings, (0, 0), crate::world::TreeClimate { lat: 45., tree_line: 1700. }, |_, _| Some(0.), &mut out);
            out.len()
        };
        assert_eq!(count(&s), 0);
        s.labels.push(crate::world::Label { kind: "village".into(), name: String::new(), at: geo(&r, 120., 120.) });
        assert!((25..=210).contains(&count(&s)));
    }

    #[test]
    fn rural_approaches_require_a_settlement_a_group_and_a_road() {
        let r = route();
        let mut scene = street_scene(&r, &[]);
        let mut houses = cottages(&r);
        for b in &mut houses {
            b.use_kind = crate::world::BuildingUse::Unknown;
            b.height = 7.;
        }
        let count = |s: &Scenery, b: &[Footprint]| {
            let world = World::with_map_course(r.clone(), None, 0., Some(s), b, true);
            let mut out = Vec::new();
            gardens::shelter(
                &world.scene,
                &world.buildings,
                (0, 0),
                crate::world::TreeClimate { lat: 48., tree_line: 1700. },
                |x, z| ((z - 50.).abs() > 6. && !(80. ..100.).contains(&x)).then_some(0.),
                &mut out,
            );
            assert!(out.iter().all(|(_, p)| !(80. ..100.).contains(&p[0]) && (p[2] - 50.).abs() > 6. && (p[2] - 50.).abs() <= 25.));
            out
        };
        assert!(count(&scene, &houses).is_empty());
        scene.labels.push(crate::world::Label { kind: "hamlet".into(), name: String::new(), at: geo(&r, 110., -920.) });
        assert!(count(&scene, &houses[..1]).is_empty());
        let first = count(&scene, &houses);
        assert!(first.iter().any(|(k, _)| *k == BUSH) && first.iter().any(|(k, _)| *k != BUSH));
        houses.reverse();
        assert_eq!(first, count(&scene, &houses));
        scene.roads.clear();
        assert!(count(&scene, &houses).is_empty());
    }

    #[test]
    fn mixed_village_planting_has_a_budget_and_respects_paving_and_gate_clearance() {
        let r = route();
        let mut s = street_scene(&r, &[120.]);
        s.labels.push(crate::world::Label { kind: "village".into(), name: String::new(), at: geo(&r, 100., 100.) });
        let gate = geo(&r, 80., 62.);
        let a = geo(&r, 30., 62.);
        let b = geo(&r, 200., 62.);
        let reply = serde_json::json!({"elements":[
            {"id":5,"lat":gate[0],"lon":gate[1],"tags":{"barrier":"gate","width":"5"}},
            {"id":10,"tags":{"barrier":"fence"},"nodes":[4,5,6],"geometry":[
             {"lat":a[0],"lon":a[1]},{"lat":gate[0],"lon":gate[1]},{"lat":b[0],"lon":b[1]}]}]});
        s.boundaries = crate::world::parse_boundaries(&reply.to_string()).unwrap();
        s.areas.push(Area { kind: AreaKind::Allotments, rings: vec![rect(&r, (-20., 0.), (250., 240.))] });
        s.areas.push(Area { kind: AreaKind::Water, rings: vec![rect(&r, (0., 65.), (30., 170.))] });
        let world = World::with_map_course(r.clone(), None, 0., Some(&s), &cottages(&r), true);
        let chunk = world.chunk(0, 0);
        assert_eq!(chunk.trees, world.chunk(0, 0).trees);
        for p in chunk.trees.chunks_exact(TREE_FLOATS) {
            let (x, z) = (p[0] as f64, p[2] as f64);
            assert!(!world.scene.near_gate(x, z, 2.) && !world.scene.water.at(x, z) && !world.buildings.covers(x, z));
            assert!((z - 50.).abs() >= 4.5);
        }
        let mut out = vec![];
        gardens::shelter(&world.scene, &world.buildings, (0, 0), crate::world::TreeClimate { lat: 48., tree_line: 1700. }, |_, _| Some(0.), &mut out);
        assert!((50..=200).contains(&out.len()));
    }
}
