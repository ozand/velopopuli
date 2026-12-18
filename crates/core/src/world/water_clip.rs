//! Cuts open water out of paved footprints while preserving the original water plane.

use super::{CELLS, CHUNK};
use std::collections::HashMap;

type Xz = (f64, f64);
const GRID: f64 = CHUNK / CELLS as f64;

struct Span {
    area: usize,
    corners: [Xz; 4],
}

/// Each horizontal band ends at a terrain row or an OSM vertex. Inside it
/// both banks are straight, including those around holes and river islands.
#[derive(Default)]
pub(super) struct Banks {
    rows: HashMap<(i32, i32), Vec<Span>>,
}

impl Banks {
    pub(super) fn new(areas: &[Vec<Vec<Xz>>]) -> Self {
        let mut banks = Self::default();
        for (area, rings) in areas.iter().enumerate() {
            let mut rows: HashMap<i32, Vec<(Xz, Xz)>> = HashMap::new();
            for ring in rings {
                for i in 0..ring.len() {
                    let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
                    if a.1 == b.1 {
                        continue;
                    }
                    let (lo, hi) = if a.1 < b.1 { (a, b) } else { (b, a) };
                    for j in (lo.1 / GRID).floor() as i32..(hi.1 / GRID).ceil() as i32 {
                        rows.entry(j).or_default().push((lo, hi));
                    }
                }
            }
            for (j, edges) in rows {
                let bottom = j as f64 * GRID;
                let top = bottom + GRID;
                let mut cuts = vec![bottom, top];
                cuts.extend(edges.iter().flat_map(|(a, b)| [a.1, b.1]).filter(|&z| z > bottom && z < top));
                cuts.sort_by(f64::total_cmp);
                cuts.dedup();
                let mut xs = Vec::new();
                for z in cuts.windows(2) {
                    let (lo, hi) = (z[0], z[1]);
                    xs.clear();
                    for &(a, b) in &edges {
                        if a.1 > lo || b.1 < hi {
                            continue;
                        }
                        let x = |v| a.0 + (b.0 - a.0) * ((v - a.1) / (b.1 - a.1));
                        xs.push((x(lo), x(hi)));
                    }
                    xs.sort_by(|a, b| (a.0 + a.1).total_cmp(&(b.0 + b.1)));
                    for &[left, right] in xs.as_chunks::<2>().0 {
                        let corners = [(left.0, lo), (left.1, hi), (right.1, hi), (right.0, lo)];
                        for cx in (left.0.min(left.1) / CHUNK).floor() as i32..(right.0.max(right.1) / CHUNK).ceil() as i32 {
                            banks.rows.entry((cx, j)).or_default().push(Span { area, corners });
                        }
                    }
                }
            }
        }
        banks
    }

    fn row(&self, cx: i32, j: i32) -> &[Span] {
        self.rows.get(&(cx, j)).map_or(&[], Vec::as_slice)
    }

    pub(super) fn area_index(&self, p: Xz) -> Option<usize> {
        self.row((p.0 / CHUNK).floor() as i32, (p.1 / GRID).floor() as i32).iter().find(|span| super::pavement::contains(&span.corners, p)).map(|span| span.area)
    }

    pub(super) fn contains(&self, p: Xz) -> bool {
        self.area_index(p).is_some()
    }

    pub(super) fn touches(&self, cx: i32, cz: i32) -> bool {
        (0..CELLS as i32).any(|j| self.rows.contains_key(&(cx, cz * CELLS as i32 + j)))
    }

    /// At the end of a surveyed reach the next line segment can still cross
    /// its bank. Remove the common area, including at a chunk boundary.
    pub(super) fn outside_banks(&self, triangle: [[f32; 3]; 3]) -> Vec<[[f32; 3]; 3]> {
        let span = |axis: usize, step: f64| {
            let values = triangle.map(|p| (p[axis] as f64 / step).floor() as i32);
            *values.iter().min().unwrap()..=*values.iter().max().unwrap()
        };
        let mut masks = Vec::new();
        for x in span(0, CHUNK) {
            for j in span(2, GRID) {
                for band in self.row(x, j) {
                    if !masks.contains(&band.corners) {
                        masks.push(band.corners);
                    }
                }
            }
        }
        if masks.is_empty() {
            vec![triangle]
        } else {
            outside_roads(triangle, &masks)
        }
    }

    /// Keep a cell's exact shore, including a narrow channel which has no
    /// wet grid vertex. Overlapping map tiles must only paint one sheet.
    pub(super) fn cell(&self, i: i32, j: i32, mut level: impl FnMut(usize, Xz) -> Option<f64>, mut emit: impl FnMut([[f32; 3]; 3])) {
        let x = i as f64 * GRID;
        let mut earlier = Vec::new();
        for span in self.row(i.div_euclid(CELLS as i32), j) {
            let c = span.corners;
            if c[0].0.min(c[1].0) >= x + GRID || c[2].0.max(c[3].0) <= x {
                continue;
            }
            let flat = c.map(|(x, z)| [x, 0., z]);
            let (left, _) = split(&flat, |p| p[0] - x);
            let (mut band, _) = split(&left, |p| x + GRID - p[0]);
            if band.len() < 3 {
                continue;
            }
            for v in &mut band {
                let Some(y) = level(span.area, (v[0], v[2])) else { return };
                v[1] = y;
            }
            for edge in band[1..].windows(2) {
                let tri = [band[0], edge[0], edge[1]].map(|p| p.map(|v| v as f32));
                if oriented_area(tri) <= 0. {
                    continue;
                }
                if earlier.is_empty() {
                    emit(tri);
                } else {
                    for piece in outside_roads(tri, &earlier) {
                        emit(piece);
                    }
                }
            }
            earlier.push(c);
        }
    }
}

fn oriented_area([a, b, c]: [[f32; 3]; 3]) -> f32 {
    (b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2])
}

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
    let lo = std::array::from_fn(|i| triangle[0][i].min(triangle[1][i]).min(triangle[2][i]));
    let hi = std::array::from_fn(|i| triangle[0][i].max(triangle[1][i]).max(triangle[2][i]));
    let mut pieces = vec![source.to_vec()];
    for road in footprints {
        if !overlaps_cell(lo, hi, std::slice::from_ref(road)) {
            continue;
        }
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
                let piece = [a, b, c].map(|p| p.map(|v| v as f32));
                // Reject slivers that collapse or reverse when packed into the GPU buffer.
                if oriented_area(piece) * oriented_area(triangle) > 0. {
                    result.push(piece);
                }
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
    fn exact_banks_join_across_chunks_without_flooding_islands_or_double_painting() {
        // An oblique channel, split by a tile overlap and a dry island.
        let reach = vec![vec![(231., 0.), (241., 20.), (249., 20.), (239., 0.)], vec![(239., 8.), (241., 8.), (241., 12.), (239., 12.)]];
        let banks = Banks::new(&[reach.clone(), reach]);
        assert!(banks.contains((237., 6.)));
        assert!(!banks.contains((240., 10.)));
        assert!(!banks.contains((230., 0.)));
        let mut area = 0.;
        let mut seam = [Vec::new(), Vec::new()];
        for i in 23..=24 {
            for j in 0..2 {
                banks.cell(
                    i,
                    j,
                    |_, (x, z)| Some(100. + x * 0.01 - z * 0.1),
                    |t| {
                        let [a, b, c] = t;
                        assert!(oriented_area(t) > 0.);
                        area += ((b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2])) * 0.5;
                        for [x, y, z] in t {
                            assert!(x >= 231. + z * 0.5 - 1e-4 && x <= 239. + z * 0.5 + 1e-4);
                            assert!((y - (100. + x * 0.01 - z * 0.1)).abs() < 1e-4);
                            if x == 240. {
                                seam[(i - 23) as usize].push((z, y));
                            }
                        }
                    },
                );
            }
        }
        assert!((area - (8. * 20. - 2. * 4.)).abs() < 1e-3, "area {area}");
        for points in &mut seam {
            points.sort_by(|a, b| a.0.total_cmp(&b.0));
            points.dedup();
        }
        assert!(!seam[0].is_empty());
        assert_eq!(seam[0], seam[1]);
    }

    #[test]
    fn a_channel_between_grid_points_keeps_its_width_and_only_one_surface() {
        let banks = Banks::new(&[vec![vec![(2., -20.), (2., 20.), (5., 20.), (5., -20.)]]]);
        let mut area = 0.;
        banks.cell(
            0,
            0,
            |_, _| Some(5.),
            |[a, b, c]| {
                area += ((b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2])) * 0.5;
            },
        );
        assert_eq!(area, 30.);
        let ribbon = [[3., 7., 0.], [3., 7., 6.], [6., 7., 0.]];
        let trimmed = banks.outside_banks(ribbon);
        assert!(!trimmed.is_empty());
        assert!(trimmed.iter().flatten().all(|p| p[0] >= 5.));
    }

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
        assert!(mesh.water.chunks_exact(3).all(|p| (54.999..=82.001).contains(&p[0])), "the sheet must end at the bank");
        // A parallel centreline must not add another layer on top of the polygon.
        assert!(mesh.water.chunks_exact(3).all(|p| (p[1] - 99.5).abs() < 0.01));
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
