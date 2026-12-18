//! Small, render-only features on one street-facing exterior wall.
//! Keep all dimensions in wall metres, independent of the window atlas.
use super::{Building, BuildingMesh, BuildingUse};

type Point = (f64, f64);

pub(super) fn draw(mesh: &mut BuildingMesh, b: &Building, [a, c]: [Point; 2], [low, high, top]: [f64; 3], bays: f64, roof: [f32; 3]) {
    let utility = b.use_kind == BuildingUse::Utility;
    if !(utility || b.use_kind == BuildingUse::Home)
        || b.part
        || b.min_height > 0.
        || b.min_level != 0
        || !b.holes.is_empty()
        || b.levels.is_some_and(|n| n > 3)
        || b.height > 10.
        || top - high < 2.6
        || high - low > 0.45
    {
        return;
    }
    let length = (c.0 - a.0).hypot(c.1 - a.1);
    let (u, v) = ((c.0 - a.0) / length, (c.1 - a.1) / length);
    let normal = [v, 0., -u];
    let at = |s: f64, y: f64, depth: f64| [a.0 + u * s + v * depth, y, a.1 + v * s - u * depth];
    let mut panel = |left, right, bottom, head, depth, colour| {
        mesh.quad([at(left, bottom, depth), at(right, bottom, depth), at(right, head, depth), at(left, head, depth)], normal, [colour; 4]);
    };

    let stone = [0.19, 0.18, 0.16];
    let trim = [0.73, 0.67, 0.54];
    let timber = if b.seed & 1 == 0 { [0.15, 0.065, 0.027] } else { [0.065, 0.10, 0.095] };
    let bottom = low - 0.08;
    panel(0., length, bottom, high + 0.31, 0.025, stone);
    panel(0., length, top - 0.18, top - 0.02, 0.025, roof);

    if utility {
        // A wide pair of leaves for a garage or store, with a central jamb.
        let half = (length * 0.35).min(1.45);
        let x = length * 0.5;
        let head = high + 2.32;
        panel(x - half - 0.10, x + half + 0.10, bottom, head + 0.1, 0.045, trim);
        panel(x - half, x + half, bottom, head, 0.065, timber);
        panel(x - 0.045, x + 0.045, bottom, head, 0.085, stone);
        return;
    }

    // Window panes occupy the middle of a bay. Use the clear wall between
    // adjacent panes, or the end of a single bay only when there is room.
    let bay = length / bays;
    let x = if bays == 1. {
        if bay < 5. {
            return;
        }
        0.15 * length
    } else {
        let middle = if b.seed & 2 == 0 { (bays * 0.5).floor() } else { (bays * 0.5).ceil() };
        middle * bay
    };
    let head = high + 2.12;
    panel(x - 0.645, x + 0.645, bottom, head + 0.1, 0.045, trim);
    panel(x - 0.54, x + 0.54, bottom, head, 0.065, timber);
    panel(x - 0.36, x + 0.36, head - 0.78, head - 0.2, 0.085, [0.085, 0.15, 0.21]);

    let half = 0.94_f64.min(x - 0.02);
    let left = x - half;
    let right = x + half;
    panel(left, right, head + 0.07, head + 0.19, 0.64, roof.map(|v| v * 0.74));
    let canopy = [at(left, head + 0.34, 0.), at(right, head + 0.34, 0.), at(right, head + 0.19, 0.64), at(left, head + 0.19, 0.64)];
    mesh.quad(canopy, [0., 1., 0.], [roof; 4]);
    // Close the soffit and both returns, visible from a rider below the eaves.
    let soffit = canopy.map(|[x, y, z]| [x, y - 0.12, z]);
    let shadow = roof.map(|v| v * 0.55);
    mesh.quad(soffit, [0., -1., 0.], [shadow; 4]);
    for (i, j, side) in [(0, 3, -1.), (1, 2, 1.)] {
        mesh.quad([canopy[i], canopy[j], soffit[j], soffit[i]], [side * u, 0., side * v], [shadow; 4]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::{Footprint, World};
    use std::sync::Arc;

    #[test]
    fn one_entrance_faces_the_road_without_changing_the_height_or_window_atlas() {
        let route = Arc::new(build_route("lane", &[45., 45.006].map(|lat| RawPoint { lat, lon: 7., ele: Some(100.) })).unwrap());
        for side in [-1., 1.] {
            let ring = [(20., 20.), (30., 20.), (30., 36.), (20., 36.), (20., 20.)]
                .map(|(x, z)| {
                    let (lat, lon) = route.to_lat_lon(side * x, z);
                    [lat, lon]
                })
                .to_vec();
            let f = Footprint { ring, height: 7., measured: true, levels: Some(2), use_kind: BuildingUse::Home, ..Default::default() };
            let mut world = World::new(route.clone(), None, 0.).with_buildings(&[f]);
            let key = if side < 0. { -1 } else { 0 };
            // Isolate the facade from the procedural hills used when no DEM is loaded.
            let building = &mut world.buildings.by_chunk.get_mut(&(key, 0)).unwrap()[0];
            assert!(building.front.is_some());
            building.ground.fill(100.);
            let mesh = world.buildings.mesh_on(key, 0, |_| Some(100.));
            // The porch is on the outside of the wall nearest the rider, never on a side wall.
            assert!(mesh.positions.chunks_exact(3).any(|p| (p[0].abs() - 19.36).abs() < 0.01));
            assert!(mesh.positions.chunks_exact(3).all(|p| p[1] <= 107.001 && p[0].abs() <= 30.001 && (19.999..=36.001).contains(&p[2])));
            let b = &mut world.buildings.by_chunk.get_mut(&(key, 0)).unwrap()[0];
            b.front = None;
            let plain = world.buildings.mesh_on(key, 0, |_| Some(100.));
            assert!(mesh.vertices() <= plain.vertices() + 60);
            let textured = |m: &BuildingMesh| m.uvs.chunks_exact(2).filter(|uv| uv[0] < -512.).map(|uv| [uv[0], uv[1]]).collect::<Vec<_>>();
            assert_eq!(textured(&mesh), textured(&plain));
        }
    }

    #[test]
    fn utility_doors_are_grounded_and_unsafe_entrances_are_skipped() {
        let make = |b: &Building, heights| {
            let mut m = BuildingMesh::default();
            draw(&mut m, b, [(0., 0.), (5., 0.)], heights, 1., [0.2; 3]);
            m
        };
        let mut b = Building { use_kind: BuildingUse::Utility, height: 3., ..Default::default() };
        let safe = [100., 100.15, 103.];
        let m = make(&b, safe);
        assert_eq!(m.vertices(), 30);
        assert!(m.positions.chunks_exact(3).any(|p| p[1] < 100.));
        assert!(m.positions.chunks_exact(3).all(|p| p[1] <= 103. && p[2] <= 0. && p[2] > -0.1));
        assert_eq!(make(&b, [100., 101., 105.]).vertices(), 0);
        assert_eq!(make(&b, [100., 100., 102.]).vertices(), 0);
        b.min_height = 1.;
        assert_eq!(make(&b, safe).vertices(), 0);
        b.min_height = 0.;
        b.part = true;
        assert_eq!(make(&b, safe).vertices(), 0);
        b.part = false;
        b.use_kind = BuildingUse::Apartments;
        assert_eq!(make(&b, safe).vertices(), 0);
        b.use_kind = BuildingUse::Home;
        b.holes.push(vec![(1., 1.), (2., 2.), (2., 1.)]);
        assert_eq!(make(&b, safe).vertices(), 0);
    }
}
