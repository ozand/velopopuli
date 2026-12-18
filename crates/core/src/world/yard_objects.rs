//! Illustrative roadside details for low-rise homes. A parked car needs a
//! mapped service access and a clear, nearly level space beside it.
use super::{
    front_fences::Section,
    height::hash2,
    linear,
    scenery::{nearest_on_segment, to_segment},
    venue::{beam, post},
    RoadKind, TriMesh, World, CHUNK, TREE_FLOATS,
};

type Point = (f64, f64);
const LIMIT: usize = 12;

fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Local x runs along the access and local z points towards the house.
struct Site {
    at: Point,
    axis: Point,
    seed: f64,
    car: bool,
}

impl Site {
    fn offset(&self, x: f64, z: f64) -> Point {
        let (u, v) = self.axis;
        (self.at.0 + u * x - v * z, self.at.1 + v * x + u * z)
    }

    fn render(&self, mesh: &mut TriMesh, y: f64, ground: &impl Fn(f64, f64) -> Option<f64>) {
        let p = |x, h, z| {
            let (a, b) = self.offset(x, z);
            [a, y + h, b]
        };
        let trim = [0.13, 0.15, 0.17];
        if !self.car {
            let paint = if self.seed < 0.7 { [0.25, 0.39, 0.48] } else { [0.60, 0.19, 0.12] };
            post(mesh, p(0., -0.18, 0.), 1.30, 0.09, [0.39, 0.32, 0.24]);
            beam(mesh, p(-0.25, 1.23, 0.), p(0.25, 1.23, 0.), 0.32, 0.36, paint);
            beam(mesh, p(-0.29, 1.43, 0.), p(0.29, 1.43, 0.), 0.39, 0.05, trim);
            beam(mesh, p(-0.17, 1.30, -0.165), p(0.17, 1.30, -0.165), 0.02, 0.035, trim);
            return;
        }

        let colours = [[0.78, 0.79, 0.80], [0.20, 0.27, 0.34], [0.66, 0.17, 0.13], [0.34, 0.46, 0.54], [0.48, 0.49, 0.44]];
        let paint = colours[(self.seed * colours.len() as f64) as usize % colours.len()];
        beam(mesh, p(-2.10, 0.56, 0.), p(2.10, 0.56, 0.), 1.76, 0.65, paint);
        // Slanted windscreen, side glazing and roof. The wheel faces sit
        // just beyond the sill, each resting on its own terrain sample.
        let base = [p(-1.68, 0.87, -0.82), p(1.38, 0.87, -0.82), p(1.38, 0.87, 0.82), p(-1.68, 0.87, 0.82)];
        let top = [p(-1.20, 1.41, -0.68), p(0.73, 1.41, -0.68), p(0.73, 1.41, 0.68), p(-1.20, 1.41, 0.68)];
        for i in 0..4 {
            let j = (i + 1) % 4;
            let (dx, dz) = (base[j][0] - base[i][0], base[j][2] - base[i][2]);
            mesh.quad([base[i], base[j], top[j], top[i]], [dz, 0., -dx], [linear([0.16, 0.25, 0.31]); 4]);
        }
        beam(mesh, p(-1.22, 1.43, 0.), p(0.75, 1.43, 0.), 1.40, 0.07, paint);
        for side in [-1., 1.] {
            beam(mesh, p(-0.3, 0.86, 0.83 * side), p(-0.3, 1.43, 0.69 * side), 0.075, 0.05, trim);
            for end in [-1., 1.] {
                let x = end * 1.35;
                let (u, v) = self.offset(x, 0.83 * side);
                let h = ground(u, v).unwrap_or(y) - y + 0.31;
                let facing = [-self.axis.1 * side, 0., self.axis.0 * side];
                let rim = |i: usize, z: f64| {
                    let a = i as f64 * std::f64::consts::FRAC_PI_4;
                    p(x + 0.32 * a.cos(), h + 0.32 * a.sin(), z * side)
                };
                for i in 0..8 {
                    let a = rim(i, 0.93);
                    let b = rim(i + 1, 0.93);
                    mesh.triangle([p(x, h, 0.93 * side), a, b], facing, [linear([0.35; 3]), linear(trim), linear(trim)], [[0.; 2]; 3]);
                    let c = p(x, h, 0.93 * side);
                    mesh.quad([a, b, rim(i + 1, 0.72), rim(i, 0.72)], [a[0] - c[0], a[1] - c[1], a[2] - c[2]], [linear(trim); 4]);
                }
                let lamp = if end > 0. { [0.93, 0.89, 0.72] } else { [0.75, 0.05, 0.03] };
                beam(mesh, p(end * 2.11, 0.66, side * 0.49), p(end * 2.11, 0.66, side * 0.81), 0.05, 0.15, lamp);
            }
        }
    }
}

pub(super) fn draw(world: &World, (cx, cz): (i32, i32), planted: &[(u8, [f32; TREE_FLOATS])], mesh: &mut TriMesh, ground: impl Fn(f64, f64) -> Option<f64>, fences: &[Section]) -> Vec<(Point, f64)> {
    let scene = &world.scene;
    let (x0, z0) = (cx as f64 * CHUNK, cz as f64 * CHUNK);
    let inside = |(x, z): Point, margin: f64| (x0 + margin..x0 + CHUNK - margin).contains(&x) && (z0 + margin..z0 + CHUNK - margin).contains(&z);
    let mut homes: Vec<_> = world.buildings.homes_near(cx, cz).filter(|&(p, _)| inside(p, 0.)).collect();
    if homes.is_empty() {
        return Vec::new();
    }
    homes.sort_by(|&(a, _), &(b, _)| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let roads: Vec<_> = scene.roads_in(cx, cz).filter(|s| !s.cap && !s.casing && !s.steel).collect();
    let mut placed = Vec::new();
    for (house, radius) in homes.into_iter().take(64) {
        if placed.len() >= LIMIT {
            break;
        }
        let seed = hash2(house.0.round() as i32, house.1.round() as i32);
        if seed < 0.23 || world.field.nearest_sample(house.0, house.1).is_none() {
            continue;
        }
        let Some((dist, foot, road)) = roads
            .iter()
            .filter(|s| matches!(s.kind, RoadKind::Service | RoadKind::Minor))
            .map(|s| {
                let p = nearest_on_segment(house, s.a, s.b);
                (distance(house, p), p, s)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
        else {
            continue;
        };
        if dist > radius + 25. || dist < radius + road.half + 3. {
            continue;
        }
        let inward = ((house.0 - foot.0) / dist, (house.1 - foot.1) / dist);
        let edge = (road.b.0 - road.a.0, road.b.1 - road.a.1);
        if (edge.0 * inward.0 + edge.1 * inward.1).abs() > 0.25 * edge.0.hypot(edge.1) {
            continue;
        }
        let car = road.kind == RoadKind::Service && seed < 0.76;
        let clearance = if car { 2.45 } else { 0.42 };
        let axis = (inward.1, -inward.0);
        let side = if seed < 0.5 { -1. } else { 1. };
        // Offset from the direct approach to the entrance. Never put an
        // object on the driveway itself, including its turning area.
        for shift in [side, -side] {
            let along = shift * if car { 4.9 } else { 3.2 };
            let setback = (road.half + if car { 3.6 } else { 2.4 }).max(if road.kind == RoadKind::Minor { 9.8 } else { 0. });
            if setback > dist - 1. {
                continue;
            }
            let at = (foot.0 + inward.0 * setback + along * axis.0, foot.1 + inward.1 * setback + along * axis.1);
            let (x, z) = at;
            if !inside(at, clearance + 1.)
                || scene.near_gate(x, z, clearance + 1.)
                || world.buildings.near(x, z, clearance + 0.5)
                || scene.park.at(x, z)
                || scene.industrial.at(x, z)
                || scene.forest.at(x, z)
                || fences.iter().any(|f| f.near(at, clearance + 0.3))
                || placed.iter().any(|&(p, _)| distance(p, at) < 10.)
                || planted.iter().any(|(_, t)| distance((t[0] as f64, t[2] as f64), at) < clearance + 1.5)
                || roads.iter().any(|s| to_segment(at, s.a, s.b) < s.half + clearance + 0.5)
                || world.scene.beside_route(&world.route, at).is_some_and(|k| k.d < k.half + clearance + 1.)
            {
                continue;
            }
            // Fence fragments belong to the chunk containing their midpoint.
            // Either endpoint can extend into the next yard across a seam.
            if (cx - 1..=cx + 1)
                .any(|u| (cz - 1..=cz + 1).any(|v| scene.boundaries.get(&(u, v)).into_iter().flatten().any(|run| run.points.windows(2).any(|p| to_segment(at, p[0], p[1]) < clearance + 1.))))
            {
                continue;
            }
            let Some(y) = ground(x, z) else { continue };
            let site = Site { at, axis, seed, car };
            if car
                && [(-2.1, -0.95), (-2.1, 0.95), (2.1, -0.95), (2.1, 0.95)].iter().any(|&(u, v)| {
                    let p = site.offset(u, v);
                    ground(p.0, p.1).is_none_or(|h| (h - y).abs() > 0.12)
                })
            {
                continue;
            }
            site.render(mesh, y, &ground);
            placed.push((at, clearance));
            break;
        }
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpx::{build_route, RawPoint},
        world::{BuildingUse, Footprint, Road, Scenery},
    };
    use std::sync::Arc;
    fn street(kind: RoadKind, reversed: bool) -> World {
        let r = Arc::new(build_route("access", &[7., 7.01].map(|lon| RawPoint { lat: 45., lon, ele: Some(110.) })).unwrap());
        let geo = |x, z| {
            let (lat, lon) = r.to_lat_lon(x, z);
            [lat, lon]
        };
        let mut homes: Vec<_> = (0..12)
            .map(|i| {
                let x = 18. + i as f64 * 18.;
                Footprint { use_kind: BuildingUse::Home, height: 6.5, ring: vec![geo(x - 5., 75.), geo(x + 5., 75.), geo(x + 5., 85.), geo(x - 5., 85.), geo(x - 5., 75.)], ..Default::default() }
            })
            .collect();
        if reversed {
            homes.reverse();
        }
        let mut scene = Scenery::default();
        for (kind, line) in [(kind, vec![geo(0., 60.), geo(240., 60.)]), (RoadKind::Footway, vec![geo(80., 38.), geo(80., 91.)])] {
            scene.roads.push(Road { kind, line, oneway: false, bicycle: None });
        }
        World::with_map_course(r, None, 0., Some(&scene), &homes, true)
    }

    #[test]
    fn yard_sites_respect_access_and_keep_one_owner() {
        let render = |world: &World, chunk| {
            let mut mesh = TriMesh::default();
            let placed = draw(world, chunk, &[], &mut mesh, |_, _| Some(0.), &[]);
            assert!(mesh.positions.iter().all(|v| v.is_finite()));
            assert!(mesh.vertices() <= LIMIT * 600);
            (placed, mesh.positions)
        };
        let world = street(RoadKind::Service, false);
        let (sites, mesh) = render(&world, (0, 0));
        assert!(sites.iter().any(|&(_, r)| r > 2.));
        assert!(sites.iter().any(|&(_, r)| r < 1.));
        assert_eq!((sites.clone(), mesh), render(&street(RoadKind::Service, true), (0, 0)));
        assert!(render(&world, (1, 0)).0.is_empty());
        for &((x, z), margin) in &sites {
            assert!(z > 60. + 1.8 + margin && (x - 80.).abs() > 0.75 + margin);
            assert!(!world.buildings.near(x, z, margin));
        }
        assert!(render(&street(RoadKind::Minor, false), (0, 0)).0.iter().all(|&(_, r)| r < 1.));
        assert!(render(&street(RoadKind::Footway, false), (0, 0)).0.is_empty());
    }
    #[test]
    fn fences_trees_and_steep_sites_veto_parked_cars() {
        let world = street(RoadKind::Service, false);
        let mut mesh = TriMesh::default();
        let fences = [Section((0., 64.2), (240., 64.2))];
        assert!(draw(&world, (0, 0), &[], &mut mesh, |_, _| Some(0.), &fences).is_empty());
        assert!(draw(&world, (0, 0), &[], &mut mesh, |_, _| None, &[]).is_empty());
        let row: Vec<_> = (0..240).map(|i| (0, [i as f32, 0., 65., 0., 1., 1., 0., 1.])).collect();
        assert!(draw(&world, (0, 0), &row, &mut mesh, |_, _| Some(0.), &[]).is_empty());
        assert!(draw(&world, (0, 0), &[], &mut mesh, |x, _| Some(x * 0.25), &[]).iter().all(|&(_, r)| r < 1.));
    }
}
