//! Small, render-only features on one street-facing exterior wall.
//! Size trim in wall metres and align it to the existing window bays.
use super::{Building, BuildingMesh, BuildingUse};

type Point = (f64, f64);

pub(super) fn draw(mesh: &mut BuildingMesh, b: &Building, [a, c]: [Point; 2], [low, high, top]: [f64; 3], [bays, pitch, window_base]: [f64; 3], roof: [f32; 3]) {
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
    // Use the existing per-building seed. Never alter the surveyed finishes.
    let style = b.seed.unsigned_abs() % 3;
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
        if style == 1 {
            // Sectional garage door with horizontal seams and a strip of glazing.
            for k in 1..5 {
                let y = high + 0.44 * k as f64;
                panel(x - half, x + half, y, y + 0.04, 0.085, stone);
            }
            panel(x - half * 0.78, x + half * 0.78, head - 0.47, head - 0.26, 0.085, [0.18, 0.24, 0.30]);
        } else {
            panel(x - 0.045, x + 0.045, bottom, head, 0.085, stone);
            if style == 2 {
                // Battens across the paired leaves of a store.
                for y in [high + 0.45, head - 0.45] {
                    panel(x - half, x + half, y, y + 0.11, 0.095, trim);
                }
            }
        }
        return;
    }

    let bay = length / bays;
    // The shared window atlas occupies the middle 26/64 of each bay.
    // Keep trim outside the panes and clear of the doorway between bays.
    if style != 0 && bays <= 6. && bay >= 3.2 {
        let rows = ((top - window_base) / pitch).round().min(3.) as usize;
        for row in 0..rows {
            let y = top - row as f64 * pitch;
            let sill = y - 0.8 * pitch;
            if sill < high + 0.32 {
                continue;
            }
            for i in 0..bays as usize {
                let centre = (i as f64 + 0.5) * bay;
                let half = bay * 0.21;
                if style == 1 {
                    let wing = (bay * 0.29 - 0.70).min(0.42);
                    panel(centre - half - wing, centre - half, sill, y - 0.23 * pitch, 0.035, timber);
                    panel(centre + half, centre + half + wing, sill, y - 0.23 * pitch, 0.035, timber);
                } else {
                    let edge = half + 0.10;
                    panel(centre - edge, centre + edge, sill - 0.1, sill, 0.045, trim);
                    panel(centre - edge, centre + edge, y - 0.23 * pitch, y - 0.23 * pitch + 0.14, 0.035, trim);
                }
            }
        }
    }
    // Place the door between bays, or at the end of a wide single bay.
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

    let half = (if style == 0 { 0.94_f64 } else { 1.17 }).min(x - 0.02).min(length - x - 0.02);
    let left = x - half;
    let right = x + half;
    let depth = if style == 0 { 0.64 } else { 0.91 };
    if style == 2 && top - head >= 0.86 {
        // Small street-facing pediment. Its ridge never touches the main eaves.
        let eave = head + 0.16;
        let ridge = eave + 0.45;
        mesh.triangle([at(left, eave, depth), at(right, eave, depth), at(x, ridge, depth)], normal, [trim; 3], [[0.; 2]; 3]);
        for side in [left, right] {
            let slope = [at(side, eave, 0.), at(x, ridge, 0.), at(x, ridge, depth), at(side, eave, depth)];
            mesh.quad(slope, [0., 1., 0.], [roof; 4]);
        }
        let soffit = [at(left, eave, 0.), at(right, eave, 0.), at(right, eave, depth), at(left, eave, depth)];
        mesh.quad(soffit, [0., -1., 0.], [timber; 4]);
        return;
    }
    panel(left, right, head + 0.07, head + 0.19, depth, roof.map(|v| v * 0.74));
    let canopy = [at(left, head + 0.34, 0.), at(right, head + 0.34, 0.), at(right, head + 0.19, depth), at(left, head + 0.19, depth)];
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
    fn seeded_variants_fit_the_original_wall_and_change_windows_and_doors() {
        let make = |seed, use_kind, span| {
            let b = Building { use_kind, seed, height: 7., levels: Some(2), measured: true, ..Default::default() };
            let mut m = BuildingMesh::default();
            draw(&mut m, &b, [(0., 0.), (span, 0.)], [100., 100., 107.], [3., 3., 101.], [0.2; 3]);
            m
        };
        let home = BuildingUse::Home;
        let plain = make(0, home, 12.);
        let shutters = make(1, home, 12.);
        let gabled = make(2, home, 12.);
        assert_ne!(plain.positions, shutters.positions);
        assert_ne!(shutters.positions, gabled.positions);
        assert_eq!(gabled.positions, make(2, home, 12.).positions);
        assert!(shutters.positions.chunks_exact(3).any(|p| p[1] > 105. && p[2] < -0.02));
        assert!(gabled.positions.chunks_exact(3).any(|p| p[1] > 102.69 && p[2] < -0.9));
        for mesh in [&plain, &shutters, &gabled] {
            assert!(mesh.positions.chunks_exact(3).all(|p| (0.0..=12.0).contains(&p[0]) && p[1] <= 107. && (-0.92..=0.).contains(&p[2])));
            assert!(mesh.vertices() <= 3 * (20 + 3 * 2 * 4));
            assert!(mesh.uvs.iter().all(|v| *v == 0.));
        }
        let utility = BuildingUse::Utility;
        assert_ne!(make(0, utility, 5.).positions, make(1, utility, 5.).positions);
        assert_ne!(make(1, utility, 5.).positions, make(2, utility, 5.).positions);
        for seed in 0..3 {
            assert_eq!(make(seed, BuildingUse::Apartments, 20.).vertices(), 0);
            assert!(make(seed, utility, 5.).vertices() <= 54);
        }
    }

    #[test]
    fn utility_doors_are_grounded_and_unsafe_entrances_are_skipped() {
        let make = |b: &Building, heights| {
            let mut m = BuildingMesh::default();
            draw(&mut m, b, [(0., 0.), (5., 0.)], heights, [1., 3., heights[2]], [0.2; 3]);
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
