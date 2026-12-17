//! Buildings from OpenStreetMap: parsing footprints out of an Overpass API
//! reply and extruding them into simple blocks standing on the terrain.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::height::{hash2, HeightField};
pub use super::mesh::TriMesh as BuildingMesh;
use super::CHUNK;
use crate::gpx::Route;

/// A building outline as mapped: a closed ring of `[lat, lon]` and a height in metres.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Footprint {
    pub id: u64,
    pub height: f32,
    pub ring: Vec<[f64; 2]>,
}

#[derive(Deserialize)]
struct Reply {
    elements: Vec<Element>,
}

#[derive(Deserialize)]
struct Element {
    id: u64,
    #[serde(default)]
    tags: HashMap<String, String>,
    /// Present on ways. Entries can be null where a node fell outside the query.
    #[serde(default)]
    geometry: Vec<Option<LatLon>>,
    /// Present on multipolygon relations.
    #[serde(default)]
    members: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    #[serde(default)]
    role: String,
    #[serde(default)]
    geometry: Vec<Option<LatLon>>,
}

#[derive(Deserialize, Clone, Copy)]
struct LatLon {
    lat: f64,
    lon: f64,
}

/// Reads the number at the start of a tag value such as `"12"`, `"7.5 m"` or `"3;4"`.
pub(super) fn leading_number(s: &str) -> Option<f32> {
    let s = s.trim();
    let end = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    s[..end].parse().ok()
}

/// A measured height wins over the number of storeys, including in tile data.
pub(super) fn mapped_height(height: Option<f32>, levels: Option<f32>) -> Option<f32> {
    let valid = |v: &f32| v.is_finite() && *v > 0.0;
    height.filter(valid).or_else(|| levels.filter(valid).map(|n| n * STOREY as f32 + 1.0)).map(|h| h.clamp(2.5, 150.0))
}

impl Footprint {
    /// Estimate an untagged outline once on import. The location seed also
    /// keeps a building stable when a tile is reissued in a different order.
    pub fn estimated_height(&self) -> f32 {
        let Some(&[lat, lon]) = self.ring.first() else { return 7.0 };
        let east = 111_195.0 * lat.to_radians().cos();
        let local = |p: [f64; 2]| ((p[1] - lon) * east, (p[0] - lat) * 111_195.0);
        let mut area = 0.0;
        let mut perimeter = 0.0;
        let mut anchor = (lat, lon);
        for pair in self.ring.windows(2) {
            let (a, b) = (local(pair[0]), local(pair[1]));
            area += a.0 * b.1 - b.0 * a.1;
            perimeter += (b.0 - a.0).hypot(b.1 - a.1);
            anchor = (anchor.0.min(pair[1][0]), anchor.1.min(pair[1][1]));
        }
        let area = area.abs() / 2.0;
        // Narrow apartment blocks and broad, hall-like roofs can cover the
        // same area. Use a rotation-independent width proxy to distinguish them.
        let width = 2.0 * area / perimeter.max(1.0);
        let (low, high) = match area {
            a if a < 45.0 || width < 2.0 => (1, 1),
            a if a < 180.0 => (1, 2),
            _ if width >= 18.0 => (2, 3),
            a if a < 400.0 => (2, 4),
            a if a < 750.0 => (3, 7),
            _ => (4, 12),
        };
        let roll = hash2((anchor.0 * 100_000.0).round() as i32, (anchor.1 * 100_000.0).round() as i32);
        let floors = low + (roll * f64::from(high - low + 1)) as i32;
        (f64::from(floors) * STOREY + 1.0) as f32
    }
}

fn height_from_tags(tags: &HashMap<String, String>, footprint: &Footprint) -> f32 {
    let number = |name| tags.get(name).and_then(|v| leading_number(v));
    if let Some(height) = mapped_height(number("height"), number("building:levels")) {
        return height;
    }
    match tags.get("building").map(String::as_str).unwrap_or("yes") {
        "garage" | "garages" | "shed" | "hut" | "cabin" | "carport" | "kiosk" | "greenhouse" | "static_caravan" => 3.0,
        "house" | "detached" | "semidetached_house" | "bungalow" | "farm" | "terrace" | "chalet" => 6.5,
        "barn" | "farm_auxiliary" | "retail" | "supermarket" | "industrial" | "warehouse" | "school" => 8.0,
        "apartments" | "hotel" | "office" | "commercial" | "hospital" | "university" | "public" | "civic" => footprint.estimated_height().max(13.0),
        "church" | "cathedral" | "chapel" | "mosque" | "temple" => 14.0,
        _ => footprint.estimated_height(),
    }
}

fn closed_ring(geometry: &[Option<LatLon>]) -> Option<Vec<[f64; 2]>> {
    let pts: Vec<LatLon> = geometry.iter().flatten().copied().collect();
    let (first, last) = (pts.first()?, pts.last()?);
    // An outline must come back to where it started; anything else is a fragment.
    (pts.len() >= 4 && pts.len() == geometry.len() && first.lat == last.lat && first.lon == last.lon).then(|| pts.iter().map(|p| [p.lat, p.lon]).collect())
}

/// Extracts building footprints from an Overpass API reply produced with `out geom`.
pub fn parse_overpass(json: &str) -> Result<Vec<Footprint>, String> {
    let reply: Reply = serde_json::from_str(json).map_err(|e| format!("Unexpected reply from the OpenStreetMap server: {e}"))?;
    let mut out = Vec::new();
    for e in reply.elements {
        let underground = e.tags.get("location").is_some_and(|v| v == "underground") || e.tags.get("layer").is_some_and(|v| v.trim_start().starts_with('-'));
        // "roof" is a canopy with no walls (petrol station forecourts, shelters).
        if underground || e.tags.get("building").is_some_and(|v| v == "roof" || v == "no") {
            continue;
        }
        let building = |id, ring| {
            let mut item = Footprint { id, height: 0.0, ring };
            item.height = height_from_tags(&e.tags, &item);
            item
        };
        if let Some(ring) = closed_ring(&e.geometry) {
            out.push(building(e.id, ring));
        }
        // Multipolygons: each closed outer ring becomes a block; courtyards are ignored.
        for (k, m) in e.members.iter().enumerate().filter(|(_, m)| m.role == "outer") {
            if let Some(ring) = closed_ring(&m.geometry) {
                out.push(building(e.id.wrapping_mul(31).wrapping_add(k as u64), ring));
            }
        }
    }
    Ok(out)
}

/// The Overpass QL query for every building within `radius_m` of a stretch of the route.
pub fn overpass_query(route: &Route, from: usize, to: usize, radius_m: f64, spacing_m: f64) -> String {
    let stride = ((spacing_m / route.step).round() as usize).max(1);
    let mut line: Vec<String> = (from..to).step_by(stride).map(|i| format!("{:.5},{:.5}", route.lat[i], route.lon[i])).collect();
    line.push(format!("{:.5},{:.5}", route.lat[to - 1], route.lon[to - 1]));
    let line = line.join(",");
    format!("[out:json][timeout:25];(way[\"building\"](around:{radius_m:.0},{line});relation[\"building\"](around:{radius_m:.0},{line}););out geom;")
}

struct Building {
    /// Outline in local metres (x, z), without a repeated closing point, wound so the area is positive.
    ring: Vec<(f64, f64)>,
    /// Terrain height under each outline vertex.
    ground: Vec<f64>,
    /// Lowest and highest ground along each wall, including the terrain between corners.
    wall_ground: Vec<(f64, f64)>,
    height: f64,
    centre: (f64, f64),
    radius: f64,
    seed: i32,
}

pub(super) fn signed_area(ring: &[(f64, f64)]) -> f64 {
    let n = ring.len();
    (0..n).map(|i| ring[i].0 * ring[(i + 1) % n].1 - ring[(i + 1) % n].0 * ring[i].1).sum::<f64>() / 2.0
}

fn cross(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    (b.0 - a.0) * (c.1 - b.1) - (b.1 - a.1) * (c.0 - b.0)
}

fn in_triangle(p: (f64, f64), a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> bool {
    cross(a, b, p) >= 0.0 && cross(b, c, p) >= 0.0 && cross(c, a, p) >= 0.0
}

/// Ear-clipping triangulation of a simple polygon with positive signed area.
pub(super) fn triangulate(ring: &[(f64, f64)]) -> Vec<[usize; 3]> {
    let mut idx: Vec<usize> = (0..ring.len()).collect();
    let mut out = Vec::with_capacity(ring.len().saturating_sub(2));
    while idx.len() > 3 {
        let m = idx.len();
        let ear = (0..m).find(|&k| {
            let (a, b, c) = (idx[(k + m - 1) % m], idx[k], idx[(k + 1) % m]);
            // A convex corner with no other vertex inside its triangle can be cut off.
            cross(ring[a], ring[b], ring[c]) > 1e-9 && !idx.iter().any(|&j| j != a && j != b && j != c && in_triangle(ring[j], ring[a], ring[b], ring[c]))
        });
        // Self-intersecting or degenerate outlines can run out of ears; close what is left as a fan.
        let Some(k) = ear else { break };
        out.push([idx[(k + m - 1) % m], idx[k], idx[(k + 1) % m]]);
        idx.remove(k);
    }
    for k in 1..idx.len().saturating_sub(1) {
        out.push([idx[0], idx[k], idx[k + 1]]);
    }
    out
}

pub(super) fn inside(ring: &[(f64, f64)], x: f64, z: f64) -> bool {
    let n = ring.len();
    let mut hit = false;
    for i in 0..n {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        if (a.1 > z) != (b.1 > z) && x < (b.0 - a.0) * (z - a.1) / (b.1 - a.1) + a.0 {
            hit = !hit;
        }
    }
    hit
}

// Wall and roof colours, authored in sRGB.
const WALLS: [[f64; 3]; 6] = [[0.86, 0.82, 0.74], [0.80, 0.74, 0.66], [0.90, 0.88, 0.84], [0.74, 0.70, 0.66], [0.84, 0.76, 0.62], [0.70, 0.62, 0.56]];
const ROOFS: [[f64; 3]; 4] = [[0.55, 0.27, 0.20], [0.36, 0.36, 0.40], [0.45, 0.33, 0.28], [0.50, 0.50, 0.50]];
/// Storey height, and the rough width of one window bay, in metres.
const STOREY: f64 = 3.0;
const BAY: f64 = 3.2;
/// A spot on the window tile that is plain wall, for roofs and gables.
const PLAIN: [f32; 2] = [0.04, 0.04];
const WALL_GROUND_SPACING: f64 = 10.0;
const SILL_CLEARANCE: f64 = 0.15;
/// A window tile is plain wall near both ends. Retain the bottom row only if
/// at least this fraction of its storey is clear of the foundation.
const VISIBLE_STOREY: f64 = 0.85;
/// Nothing is built this close to the road centreline: a mapped outline there means
/// the GPS track and the map disagree, and a wall across the road helps no one.
const ROAD_CLEARANCE: f64 = 5.5;

#[derive(Default)]
pub struct Buildings {
    by_chunk: HashMap<(i32, i32), Vec<Building>>,
    count: usize,
}

fn chunk_of(x: f64, z: f64) -> (i32, i32) {
    ((x / CHUNK).floor() as i32, (z / CHUNK).floor() as i32)
}

fn facade_bottom(top: f64, grade: f64) -> f64 {
    let above_ground = grade + SILL_CLEARANCE;
    let storeys = ((top - above_ground) / STOREY + (1.0 - VISIBLE_STOREY)).floor().max(0.0);
    (top - storeys * STOREY).max(above_ground).min(top)
}

impl Buildings {
    /// Places footprints in the route's local frame, dropping any that are
    /// implausible or that would stand on the road.
    /// `widths` is the route's road width per sample (empty: the standard width throughout).
    pub fn new(route: &Route, field: &HeightField, widths: &[f64], footprints: &[Footprint]) -> Self {
        // Clear of the road and the barriers beside it, however wide the road is there.
        let clear = |x: f64, z: f64| match field.nearest_sample(x, z) {
            Some((d, i)) => d >= ROAD_CLEARANCE.max(widths.get(i).map_or(0.0, |w| w / 2.0 + 1.8)),
            None => true,
        };
        let mut out = Buildings::default();
        for f in footprints {
            let mut ring: Vec<(f64, f64)> = f.ring.iter().map(|p| route.to_local(p[0], p[1])).collect();
            if ring.len() > 1 && ring.first() == ring.last() {
                ring.pop();
            }
            ring.dedup();
            // Mappers often add extra points along a straight wall; without them a plain
            // rectangle is recognisable as one (and gets a pitched roof).
            let mut k = 0;
            while ring.len() > 3 && k < ring.len() {
                let m = ring.len();
                let (a, p, c) = (ring[(k + m - 1) % m], ring[k], ring[(k + 1) % m]);
                let off_line = ((c.0 - a.0) * (p.1 - a.1) - (c.1 - a.1) * (p.0 - a.0)).abs() / (c.0 - a.0).hypot(c.1 - a.1).max(1e-9);
                if off_line < 0.25 {
                    ring.remove(k);
                } else {
                    k += 1;
                }
            }
            if ring.len() < 3 {
                continue;
            }
            let area = signed_area(&ring);
            if !(8.0..=60_000.0).contains(&area.abs()) {
                continue;
            }
            if area < 0.0 {
                ring.reverse();
            }
            let n = ring.len();
            let centre = (ring.iter().map(|p| p.0).sum::<f64>() / n as f64, ring.iter().map(|p| p.1).sum::<f64>() / n as f64);
            let ground: Vec<(f64, f64)> = ring.iter().map(|p| field.surface(p.0, p.1)).collect();
            // Corners, wall midpoints and the middle must all be clear of the road.
            let mid_clear = (0..n).all(|i| {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                clear((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
            });
            if ground.iter().any(|g| g.1 < ROAD_CLEARANCE) || !ring.iter().all(|p| clear(p.0, p.1)) || !mid_clear || !clear(centre.0, centre.1) {
                continue;
            }
            let radius = ring.iter().map(|p| (p.0 - centre.0).hypot(p.1 - centre.1)).fold(0.0, f64::max);
            let wall_ground = (0..n)
                .map(|i| {
                    let j = (i + 1) % n;
                    let ((x, z), (end_x, end_z)) = (ring[i], ring[j]);
                    let (dx, dz) = (end_x - x, end_z - z);
                    let steps = ((dx.hypot(dz) / WALL_GROUND_SPACING).ceil() as usize).max(2);
                    let (a, b) = (ground[i].0, ground[j].0);
                    (1..steps).fold((a.min(b), a.max(b)), |(low, high), k| {
                        let t = k as f64 / steps as f64;
                        let height = field.surface(x + dx * t, z + dz * t).0;
                        (low.min(height), high.max(height))
                    })
                })
                .collect();
            let building = Building { ground: ground.iter().map(|g| g.0).collect(), wall_ground, ring, height: f.height as f64, centre, radius, seed: (f.id ^ (f.id >> 32)) as i32 };
            out.by_chunk.entry(chunk_of(centre.0, centre.1)).or_default().push(building);
            out.count += 1;
        }
        out
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// True if the point is inside a building's outline (used to keep trees out of houses).
    pub fn covers(&self, x: f64, z: f64) -> bool {
        let (cx, cz) = chunk_of(x, z);
        // A building belongs to the chunk holding its centre but may reach into a neighbour.
        (cx - 1..=cx + 1)
            .flat_map(|ix| (cz - 1..=cz + 1).map(move |iz| (ix, iz)))
            .filter_map(|key| self.by_chunk.get(&key))
            .flatten()
            .any(|b| (x - b.centre.0).hypot(z - b.centre.1) <= b.radius + 1.5 && inside(&b.ring, x, z))
    }

    /// True if a building stands within about `reach` metres of the point.
    pub(super) fn near(&self, x: f64, z: f64, reach: f64) -> bool {
        let (cx, cz) = chunk_of(x, z);
        (cx - 1..=cx + 1)
            .flat_map(|ix| (cz - 1..=cz + 1).map(move |iz| (ix, iz)))
            .filter_map(|key| self.by_chunk.get(&key))
            .flatten()
            .any(|b| (x - b.centre.0).hypot(z - b.centre.1) <= b.radius + reach)
    }

    /// A level pad under the footprint, fading to the surrounding land beyond the walls.
    /// The same neighbouring footprints are considered on either side of a chunk boundary.
    pub(super) fn graded_ground(&self, at: (f64, f64), ground: f64) -> f64 {
        const FADE: f64 = 12.0;
        let (cx, cz) = chunk_of(at.0, at.1);
        let mut closest = FADE;
        let mut grade = ground;
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                let Some(buildings) = self.by_chunk.get(&(x, z)) else { continue };
                for b in buildings {
                    if (at.0 - b.centre.0).hypot(at.1 - b.centre.1) > b.radius + closest {
                        continue;
                    }
                    let d = if inside(&b.ring, at.0, at.1) {
                        0.0
                    } else {
                        (0..b.ring.len()).map(|i| super::scenery::to_segment(at, b.ring[i], b.ring[(i + 1) % b.ring.len()])).fold(f64::INFINITY, f64::min)
                    };
                    if d < closest {
                        closest = d;
                        grade = b.ground.iter().sum::<f64>() / b.ground.len() as f64;
                    }
                }
            }
        }
        let weight = 1.0 - super::height::smoothstep(2.0, FADE, closest);
        ground + (grade - ground).clamp(-3.0, 3.0) * weight
    }

    /// Extrudes the buildings whose centre lies in chunk `(cx, cz)`.
    pub fn mesh(&self, cx: i32, cz: i32) -> BuildingMesh {
        self.mesh_on(cx, cz, |_| None)
    }

    pub(super) fn mesh_on(&self, cx: i32, cz: i32, terrain: impl Fn((f64, f64)) -> Option<f64>) -> BuildingMesh {
        let mut mesh = BuildingMesh::default();
        let Some(list) = self.by_chunk.get(&(cx, cz)) else { return mesh };
        for b in list {
            let n = b.ring.len();
            let highest = b.ground.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            let mean = b.ground.iter().sum::<f64>() / n as f64;
            // On a slope the walls reach down past the lowest corner. The eaves sit a
            // building's height above the average ground, so the uphill side is dug in
            // (as real hillside buildings are) but always shows at least a low wall.
            let top = (mean + b.height).max(highest + 2.5);
            let linear = |c: [f64; 3], k: f64| c.map(|v| ((v * k).clamp(0.0, 1.0)).powf(2.2) as f32);
            // A slight per-building brightness shift keeps a terrace from reading as one slab.
            let shade = 0.92 + hash2(b.seed, 7) * 0.16;
            let wall = WALLS[(hash2(b.seed, 1) * WALLS.len() as f64) as usize % WALLS.len()];
            let area = signed_area(&b.ring);
            let roof = if area > 600.0 { ROOFS[3] } else { ROOFS[(hash2(b.seed, 2) * 3.0) as usize % 3] };
            // Darker at the foot, lighter at the eaves: cheap depth without textures.
            let (wall_top, wall_base, roof) = (linear(wall, shade), linear(wall, shade * 0.8), linear(roof, shade));

            let at = |p: (f64, f64), y: f64| [p.0, y, p.1];
            for i in 0..n {
                let (a, c) = (b.ring[i], b.ring[(i + 1) % n]);
                // Near roads the final lattice has been cut or filled since the
                // footprint was loaded. Keep the sill above its rendered wall grade.
                let steps = ((c.0 - a.0).hypot(c.1 - a.1) / (WALL_GROUND_SPACING * 0.5)).ceil().max(1.0) as usize;
                let (low, high) = (0..=steps).fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), j| {
                    let t = j as f64 / steps as f64;
                    let p = (a.0 + (c.0 - a.0) * t, a.1 + (c.1 - a.1) * t);
                    let (lo, hi) = terrain(p).map_or(b.wall_ground[i], |y| (y, y));
                    (low.min(lo), high.max(hi))
                });
                let base = low - 1.5;
                let window_base = facade_bottom(top, high);
                // The ring has positive area in (x, z), which puts "outside" on this side of each edge.
                let out = [c.1 - a.1, 0.0, a.0 - c.0];
                let sill_shade = ((window_base - base) / (top - base)).clamp(0.0, 1.0);
                let wall_sill = linear(wall, shade * (0.8 + 0.2 * sill_shade));
                mesh.triangle([at(a, base), at(c, base), at(c, window_base)], out, [wall_base, wall_base, wall_sill], [PLAIN; 3]);
                mesh.triangle([at(a, base), at(c, window_base), at(a, window_base)], out, [wall_base, wall_sill, wall_sill], [PLAIN; 3]);
                if window_base < top {
                    // A whole number of window bays per wall. Floor rows stay horizontal and
                    // aligned at the corners, independently of the visible foundation height.
                    let bays = ((c.0 - a.0).hypot(c.1 - a.1) / BAY).round().max(1.0) as f32;
                    let down = ((top - window_base) / STOREY) as f32;
                    mesh.triangle([at(a, window_base), at(c, window_base), at(c, top)], out, [wall_sill, wall_sill, wall_top], [[0.0, down], [bays, down], [bays, 0.0]]);
                    mesh.triangle([at(a, window_base), at(c, top), at(a, top)], out, [wall_sill, wall_top, wall_top], [[0.0, down], [bays, 0.0], [0.0, 0.0]]);
                }
            }

            let up = [0.0, 1.0, 0.0];
            if n == 4 && area < 450.0 {
                // A simple house: pitched roof with the ridge along its longer side.
                let long = |i: usize| (b.ring[(i + 1) % 4].0 - b.ring[i].0).hypot(b.ring[(i + 1) % 4].1 - b.ring[i].1);
                let r = if long(0) >= long(1) { 0 } else { 1 };
                let q = |i: usize| b.ring[(i + r) % 4];
                let mid = |a: (f64, f64), c: (f64, f64)| ((a.0 + c.0) / 2.0, (a.1 + c.1) / 2.0);
                let ridge = top + (long(r + 1) * 0.32).min(3.2);
                let (m1, m2) = (at(mid(q(1), q(2)), ridge), at(mid(q(3), q(0)), ridge));
                let eave = |i: usize| at(q(i), top);
                for (a, c, ra, rc) in [(eave(0), eave(1), m2, m1), (eave(2), eave(3), m1, m2)] {
                    mesh.triangle([a, c, rc], up, [roof; 3], [PLAIN; 3]);
                    mesh.triangle([a, rc, ra], up, [roof; 3], [PLAIN; 3]);
                }
                // The triangular gable ends, in the wall colour.
                for (i, m) in [(1, m1), (3, m2)] {
                    let (a, c) = (q(i), q((i + 1) % 4));
                    mesh.triangle([at(a, top), at(c, top), m], [c.1 - a.1, 0.0, a.0 - c.0], [wall_top; 3], [PLAIN; 3]);
                }
            } else {
                for tri in triangulate(&b.ring) {
                    mesh.triangle(tri.map(|k| at(b.ring[k], top)), up, [roof; 3], [PLAIN; 3]);
                }
            }
        }
        mesh
    }
}

#[cfg(test)]
mod height_tests {
    use super::*;

    #[test]
    fn three_storeys_and_measured_height_take_precedence_over_the_industrial_default() {
        let mut tags = HashMap::from([("building".to_string(), "industrial".to_string())]);
        let footprint = Footprint { id: 42, height: 0.0, ring: Vec::new() };
        assert_eq!(height_from_tags(&tags, &footprint), 8.0);
        tags.insert("building:levels".into(), "3".into());
        assert_eq!(height_from_tags(&tags, &footprint), 10.0);
        tags.insert("height".into(), "12.5 m".into());
        assert_eq!(height_from_tags(&tags, &footprint), 12.5);
    }

    #[test]
    fn outline_estimates_vary_by_shape_and_are_stable_across_tile_order() {
        let building = |width: f64, depth: f64, east: f64| {
            let ring = [(0., 0.), (width, 0.), (width, depth), (0., depth), (0., 0.)].map(|(x, z)| [z / 111_195., (x + east) / 111_195.]).to_vec();
            Footprint { id: 8, ring, height: 0. }
        };
        let mut block = building(15., 100., 125.);
        let expected = block.estimated_height();
        block.id = 42;
        block.ring.reverse();
        assert_eq!(block.estimated_height(), expected);
        assert!(expected > building(40., 40., 125.).estimated_height());
        assert_eq!(building(5., 6., 0.).estimated_height(), 4.);
        let mut heights: Vec<_> = (0..20).map(|i| building(15., 100., f64::from(i) * 30.).estimated_height() as i32).collect();
        heights.sort_unstable();
        heights.dedup();
        assert!(heights.len() >= 4);
    }

    #[test]
    fn sloping_walls_have_windowless_foundations_and_aligned_storeys() {
        let ring = vec![(0.0, 0.0), (40.0, 0.0), (40.0, 20.0), (0.0, 20.0)];
        let b = Building {
            ring,
            ground: vec![100.0, 106.0, 106.0, 100.0],
            wall_ground: vec![(100.0, 107.0), (106.0, 106.0), (100.0, 106.0), (100.0, 100.0)],
            height: 12.0,
            centre: (20.0, 10.0),
            radius: 25.0,
            seed: 1,
        };
        let buildings = Buildings { by_chunk: HashMap::from([((0, 0), vec![b])]), count: 1 };
        assert_eq!(buildings.graded_ground((8.0, 8.0), 101.0), 103.0);
        assert_eq!(buildings.graded_ground((70.0, 8.0), 101.0), 101.0);
        let raised = buildings.mesh_on(0, 0, |_| Some(105.0));
        for (positions, uvs) in raised.positions.chunks_exact(3).zip(raised.uvs.chunks_exact(2)) {
            if uvs != PLAIN {
                assert!(positions[1] >= 105.15);
            }
        }
        let mesh = buildings.mesh(0, 0);
        let mut textured_on_low_side = 0;
        let mut textured_on_sloping_side = 0;
        for (positions, uvs) in mesh.positions.chunks_exact(9).zip(mesh.uvs.chunks_exact(6)) {
            let p = positions.chunks_exact(3).collect::<Vec<_>>();
            let textured = uvs.chunks_exact(2).any(|uv| uv != PLAIN);
            if !textured {
                continue;
            }
            for (p, uv) in p.iter().zip(uvs.chunks_exact(2)) {
                assert!(((115.0 - p[1]) / 3.0 - uv[1]).abs() < 1e-5);
            }
            if p.iter().all(|p| p[2] == 0.0) {
                textured_on_sloping_side += 1;
                assert!(p.iter().all(|p| p[1] >= 107.15));
            }
            if p.iter().all(|p| p[0] == 0.0) {
                textured_on_low_side += 1;
                assert!(p.iter().any(|p| p[1] == 100.15));
            }
        }
        assert_eq!((textured_on_low_side, textured_on_sloping_side), (2, 2));
        assert_eq!(mesh.positions.chunks_exact(3).map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max), 115.0);
    }
}
