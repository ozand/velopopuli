//! Cuts open water out of paved footprints while preserving the original water plane.

type Point = [f64; 3];
type Polygon = Vec<Point>;

/// Fast rejection for water cells away from pavement. False positives are
/// harmless because the final clip works against actual mitred corners.
pub(super) fn overlaps_cell(lo: [f32; 3], hi: [f32; 3], roads: &[[(f64, f64); 4]]) -> bool {
    roads.iter().any(|road| !(road.iter().all(|p| p.0 < lo[0] as f64) || road.iter().all(|p| p.0 > hi[0] as f64) || road.iter().all(|p| p.1 < lo[2] as f64) || road.iter().all(|p| p.1 > hi[2] as f64)))
}

/// Triangulates the part of a ribbon triangle outside convex road footprints.
/// The half-plane normal is derived from each footprint's winding.
pub(super) fn outside_roads(triangle: [[f32; 3]; 3], footprints: &[[(f64, f64); 4]]) -> Vec<[[f32; 3]; 3]> {
    let source = triangle.map(|p| p.map(f64::from));
    let mut pieces = vec![source.to_vec()];
    for road in footprints {
        let signed: f64 = (0..4).map(|i| road[i].0 * road[(i + 1) % 4].1 - road[(i + 1) % 4].0 * road[i].1).sum();
        if signed.abs() < 1e-8 {
            continue;
        }
        let winding = signed.signum();
        let bounds = |axis: usize| road.iter().map(|p| if axis == 0 { p.0 } else { p.1 }).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
        let (x0, x1) = bounds(0);
        let (z0, z1) = bounds(1);
        // Keep unaffected pieces whole, including strips in the same chunk that only run alongside.
        let mut next = Vec::new();
        for mut inside in pieces.drain(..) {
            if inside.iter().all(|p| p[0] < x0) || inside.iter().all(|p| p[0] > x1) || inside.iter().all(|p| p[2] < z0) || inside.iter().all(|p| p[2] > z1) {
                next.push(inside);
                continue;
            }
            for i in 0..4 {
                let (a, b) = (road[i], road[(i + 1) % 4]);
                let distance = |p: Point| winding * ((b.0 - a.0) * (p[2] - a.1) - (b.1 - a.1) * (p[0] - a.0));
                let (keep, out) = split(&inside, distance);
                if out.len() >= 3 {
                    next.push(out);
                }
                inside = keep;
                if inside.len() < 3 {
                    break;
                }
            }
        }
        pieces = next;
        if pieces.is_empty() {
            return Vec::new();
        }
    }

    let mut result = Vec::new();
    for piece in pieces {
        let a = piece[0];
        for edge in piece[1..].windows(2) {
            let (b, c) = (edge[0], edge[1]);
            if ((b[0] - a[0]) * (c[2] - a[2]) - (c[0] - a[0]) * (b[2] - a[2])).abs() > 1e-8 {
                result.push([a, b, c].map(|p| p.map(|v| v as f32)));
            }
        }
    }
    result
}

fn split(polygon: &[Point], distance: impl Fn(Point) -> f64) -> (Polygon, Polygon) {
    let mut inside = Vec::new();
    let mut outside = Vec::new();
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[(i + 1) % polygon.len()];
        let (da, db) = (distance(a), distance(b));
        if da >= 0.0 {
            inside.push(a);
        } else {
            outside.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let edge = std::array::from_fn(|j| a[j] + (b[j] - a[j]) * t);
            inside.push(edge);
            outside.push(edge);
        }
    }
    (inside, outside)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn riverside_street_leaves_a_continuous_channel_even_near_a_grid_edge() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::{Area, AreaKind, Dem, Road, RoadKind, Scenery, Waterway, WaterwayKind, World, TILE};
        use std::sync::Arc;
        let start = RawPoint { lat: 45.0, lon: 7.0, ele: Some(100.0) };
        let end = RawPoint { lat: 45.006, lon: 7.0, ele: Some(100.0) };
        let route = Arc::new(build_route("riverside", &[start, end]).unwrap());
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let (zoom, keys) = Dem::plan(&route).unwrap();
        let mut dem = Dem::new(zoom);
        let pixels = [128, 100, 0].repeat(TILE * TILE);
        for key in keys {
            dem.insert_rgb(key, &pixels, 3);
        }
        let scenery = Scenery {
            roads: vec![Road { kind: RoadKind::Main, oneway: false, bicycle: None, line: vec![geo(65.0, -30.0), geo(65.0, 270.0)] }],
            areas: vec![Area { kind: AreaKind::Water, rings: vec![vec![geo(55.0, -30.0), geo(82.0, -30.0), geo(82.0, 270.0), geo(55.0, 270.0)]] }],
            waterways: vec![Waterway { kind: WaterwayKind::River, line: vec![geo(76.0, -30.0), geo(76.0, 270.0)] }],
            ..Default::default()
        };
        let world = World::with_map_course(route, Some(dem), 0.0, Some(&scenery), &[], true);
        let mesh = world.chunk(0, 0);
        let covers = |positions: &[f32], x: f32, z: f32| {
            positions.chunks_exact(9).any(|p| {
                let edge = |a: usize, b: usize| (p[b] - p[a]) * (z - p[a + 2]) - (p[b + 2] - p[a + 2]) * (x - p[a]);
                let sides = [edge(0, 3), edge(3, 6), edge(6, 0)];
                sides.iter().all(|&d| d <= 0.0) || sides.iter().all(|&d| d >= 0.0)
            })
        };
        for j in 1..239 {
            let z = j as f32 + 0.3;
            assert!(covers(&mesh.water, 76.0, z), "missing river at {z}");
            assert!(covers(&mesh.roads.positions, 65.0, z), "missing street at {z}");
            assert!(!covers(&mesh.water, 65.0, z), "water over street at {z}");
        }
    }

    #[test]
    fn clips_both_halves_of_a_sloping_river_at_road_edges() {
        let road = [(-1.0, -4.0), (1.0, -4.0), (1.0, 4.0), (-1.0, 4.0)];
        let setup = [[-5.0, 0.0, -2.0], [5.0, 10.0, -2.0], [5.0, 10.0, 2.0], [-5.0, 0.0, 2.0]];
        let pieces = [[setup[0], setup[1], setup[2]], [setup[0], setup[2], setup[3]]].into_iter().flat_map(|t| outside_roads(t, &[road])).collect::<Vec<_>>();
        let mut area = 0.0;
        for t in pieces {
            assert!(t.iter().all(|p| p[0] <= -1.0) || t.iter().all(|p| p[0] >= 1.0));
            assert!(t.iter().all(|p| (p[1] - p[0] - 5.0).abs() < 1e-5));
            let [a, b, c] = t;
            let turn = (b[0] - a[0]) * (c[2] - a[2]) - (c[0] - a[0]) * (b[2] - a[2]);
            assert!(turn > 0.0, "{t:?}");
            area += turn * 0.5;
        }
        assert!((area - 32.0).abs() < 1e-5);
    }

    #[test]
    fn clips_overlapping_carriageway_footprints_of_either_winding() {
        let river = [[-4.0, 0.0, -2.0], [4.0, 0.0, -2.0], [0.0, 0.0, 2.0]];
        let west = [(-2.0, -3.0), (0.5, -3.0), (0.5, 3.0), (-2.0, 3.0)];
        let east = [(-0.5, -3.0), (-0.5, 3.0), (2.0, 3.0), (2.0, -3.0)];
        let pieces = outside_roads(river, &[west, east]);
        assert!(!pieces.is_empty());
        assert!(pieces.iter().all(|t| t.iter().all(|p| p[0] <= -2.0) || t.iter().all(|p| p[0] >= 2.0)));
        assert!(outside_roads([[0.0; 3], [0.25, 0.0, 0.0], [0.0, 0.0, 0.25]], &[west]).is_empty());
    }
}
