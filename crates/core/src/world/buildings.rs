//! Buildings from OpenStreetMap: parsing footprints out of an Overpass API
//! reply and extruding them into simple blocks standing on the terrain.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::height::{hash2, HeightField};
pub use super::mesh::TriMesh as BuildingMesh;
use super::{Appearance, CHUNK};
use crate::gpx::Route;

mod courtyards;
mod frontage;
mod scale;
mod yards;
use courtyards::{courtyard_roof, horizontal_face, member_rings};
pub use scale::BuildingUse;

/// A building outline as mapped: a closed ring of `[lat, lon]` and a height in metres.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Footprint {
    pub id: u64,
    #[serde(default, skip_serializing_if = "BuildingUse::unknown")]
    pub use_kind: BuildingUse,
    /// Detailed caches before format 4 did not distinguish measurements from estimates.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy_dimension: bool,
    pub height: f32,
    /// True only when a valid OSM height supplied the metric dimension.
    #[serde(default)]
    pub measured: bool,
    /// Keep the mapped count even when the height is also known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub levels: Option<u16>,
    pub ring: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Appearance::is_empty")]
    pub appearance: Appearance,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holes: Vec<Vec<[f64; 2]>>,
    #[serde(default)]
    pub part: bool,
    #[serde(default)]
    pub min_height: f32,
    #[serde(default)]
    pub min_level: u16,
}

#[derive(Deserialize)]
struct Reply {
    remark: Option<String>,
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
    #[serde(rename = "ref")]
    way: Option<u64>,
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

impl Footprint {
    /// Resolve dimensions once for both Overpass and vector tiles. Ignore
    /// malformed values, but allow tall buildings beyond the old 150 m cap.
    pub(super) fn from_osm(id: u64, ring: Vec<[f64; 2]>, height: Option<f32>, levels: Option<f32>, kind: &str) -> Self {
        let height = height.filter(|&h| h > 0.0 && h <= 1000.0);
        let levels = levels.filter(|n| (1.0..=300.0).contains(n) && n.fract() == 0.0).map(|n| n as u16);
        let mut item = Self { id, use_kind: BuildingUse::parse(kind), height: 0.0, measured: height.is_some(), levels, ring, ..Self::default() };
        item.height = height.or_else(|| levels.map(|n| f32::from(n) * STOREY as f32 + 1.0)).unwrap_or_else(|| item.fallback_height(kind));
        item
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
    // Overpass can return a partial result with HTTP 200 on timeout.
    if reply.remark.is_some_and(|text| !text.trim().is_empty()) {
        return Err("Incomplete building data from Overpass".into());
    }
    let mut out = Vec::new();
    let mut relation_outlines = std::collections::HashSet::new();
    for e in reply.elements {
        let underground = e.tags.get("location").is_some_and(|v| v == "underground") || e.tags.get("layer").is_some_and(|v| v.trim_start().starts_with('-'));
        let part = e.tags.get("building:part").is_some_and(|v| v != "no");
        let kind = e.tags.get(if part { "building:part" } else { "building" }).map_or("yes", String::as_str);
        if underground || matches!(kind, "roof" | "no") || (!part && !e.tags.contains_key("building") && e.tags.contains_key("building:part")) {
            continue;
        }
        let number = |name| e.tags.get(name).and_then(|v| leading_number(v));
        let building = |id, ring| {
            let mut f = Footprint::from_osm(id, ring, number("height"), number("building:levels"), kind);
            f.part = part;
            f.appearance = Appearance::from_tags(&e.tags);
            f.min_level = number("building:min_level").filter(|n| n.fract() == 0. && *n < 300.).unwrap_or(0.) as u16;
            let base = number("min_height").unwrap_or(f32::from(f.min_level) * STOREY as f32);
            // OSM heights and levels include the clearance beneath the occupied floors.
            if base > 0. && base < 1000. {
                if !f.measured && f.levels.is_none() {
                    f.height += base;
                }
                if base < f.height {
                    f.min_height = base;
                }
            }
            f
        };
        if let Some(ring) = closed_ring(&e.geometry) {
            out.push(building(e.id, ring));
        }
        let holes = member_rings(&e.members, "inner");
        for (k, ring) in member_rings(&e.members, "outer") {
            // Keep the high bit for relation volumes so they cannot collide with way IDs.
            let mut f = building((1 << 63) | (e.id << 20) | k as u64, ring);
            let outer: Vec<_> = f.ring.iter().map(|p| (p[0], p[1])).collect();
            for (_, hole) in &holes {
                if hole.iter().all(|p| inside(&outer, p[0], p[1])) {
                    f.holes.push(hole.clone());
                }
            }
            if let Some(id) = e.members[k].way {
                relation_outlines.insert(id);
            }
            out.push(f);
        }
    }
    out.retain(|f| f.part || !relation_outlines.contains(&f.id));
    Ok(out)
}

/// The Overpass QL query for every building within `radius_m` of a stretch of the route.
pub fn overpass_query(route: &Route, from: usize, to: usize, radius_m: f64, spacing_m: f64) -> String {
    let stride = ((spacing_m / route.step).round() as usize).max(1);
    let mut line: Vec<String> = (from..to).step_by(stride).map(|i| format!("{:.5},{:.5}", route.lat[i], route.lon[i])).collect();
    line.push(format!("{:.5},{:.5}", route.lat[to - 1], route.lon[to - 1]));
    let line = line.join(",");
    format!("[out:json][timeout:25];(wr[\"building\"](around:{radius_m:.0},{line});wr[\"building:part\"](around:{radius_m:.0},{line}););out geom;")
}

#[derive(Default)]
struct Building {
    /// Road-facing wall for one illustrative entrance, never a mapped access point.
    front: Option<usize>,
    use_kind: BuildingUse,
    appearance: Appearance,
    holes: Vec<Vec<(f64, f64)>>,
    min_height: f64,
    min_level: u16,
    part: bool,
    shared_grade: Option<f64>,
    /// Outline in local metres (x, z), without a repeated closing point, wound so the area is positive.
    ring: Vec<(f64, f64)>,
    /// Terrain height under each outline vertex.
    ground: Vec<f64>,
    /// Lowest and highest ground along each wall, including the terrain between corners.
    wall_ground: Vec<(f64, f64)>,
    height: f64,
    levels: Option<u16>,
    measured: bool,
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
    yards: yards::Yards,
    villages: std::collections::HashSet<(i32, i32)>,
    verges: std::collections::HashSet<(i32, i32)>,
    by_chunk: HashMap<(i32, i32), Vec<Building>>,
    count: usize,
}

fn chunk_of(x: f64, z: f64) -> (i32, i32) {
    ((x / CHUNK).floor() as i32, (z / CHUNK).floor() as i32)
}

fn facade_bottom(top: f64, grade: f64, pitch: f64, levels: Option<u16>) -> f64 {
    let above_ground = grade + SILL_CLEARANCE;
    let storeys = ((top - above_ground) / pitch + (1.0 - VISIBLE_STOREY)).floor().max(0.0);
    let storeys = levels.map_or(storeys, |n| storeys.min(f64::from(n)));
    (top - storeys * pitch).max(above_ground).min(top)
}

impl Building {
    fn grade(&self) -> f64 {
        self.shared_grade.unwrap_or_else(|| self.ground.iter().sum::<f64>() / self.ground.len() as f64)
    }

    fn contains(&self, x: f64, z: f64) -> bool {
        inside(&self.ring, x, z) && !self.holes.iter().any(|hole| inside(hole, x, z))
    }

    fn window_rows(&self, wall_height: f64) -> (Option<u16>, f64) {
        let occupied = wall_height - self.min_height;
        let levels = self.levels.and_then(|total| total.checked_sub(self.min_level)).filter(|&n| n > 0 && occupied >= 2. * f64::from(n));
        let pitch = match levels {
            Some(n) if self.measured => (occupied - SILL_CLEARANCE) / f64::from(n),
            _ => STOREY,
        };
        // A tall untagged hall needs daylight at the eaves, not a row of
        // apartment windows for every three metres of clear height.
        let levels = if self.use_kind == BuildingUse::Hall && self.levels.is_none() { Some(1) } else { levels };
        (levels, pitch)
    }

    fn area(&self) -> f64 {
        signed_area(&self.ring) + self.holes.iter().map(|hole| signed_area(hole)).sum::<f64>()
    }
}

impl Buildings {
    /// Places footprints in the route's local frame, dropping any that are
    /// implausible or that would stand on the road.
    /// `widths` is the route's road width per sample (empty: the standard width throughout).
    pub fn new(route: &Route, field: &HeightField, widths: &[f64], footprints: &[Footprint]) -> Self {
        // Clear of the road and the barriers beside it, however wide the road is there.
        let outside = |(d, i): (f64, usize)| d >= ROAD_CLEARANCE.max(widths.get(i).map_or(0.0, |w| w / 2.0 + 1.8));
        let clear = |x: f64, z: f64| field.nearest_sample(x, z).is_none_or(outside);
        let mut out = Buildings::default();
        // Place valid parts first. Only suppress a parent once ground-level
        // parts account for its footprint, even if they came from different requests.
        let mut parts = HashMap::<_, Vec<usize>>::new();
        for f in footprints.iter().filter(|f| f.part).chain(footprints.iter().filter(|f| !f.part)) {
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
            let mut holes = Vec::new();
            for h in &f.holes {
                let mut hole: Vec<_> = h.iter().map(|p| route.to_local(p[0], p[1])).collect();
                hole.dedup();
                if hole.len() < 4 || hole.first() != hole.last() {
                    continue;
                }
                hole.pop();
                let area = signed_area(&hole);
                if area.abs() < 1. || !hole.iter().all(|&(x, z)| inside(&ring, x, z)) {
                    continue;
                }
                if area > 0. {
                    hole.reverse();
                }
                holes.push(hole);
            }
            let n = ring.len();
            let centre = (ring.iter().map(|p| p.0).sum::<f64>() / n as f64, ring.iter().map(|p| p.1).sum::<f64>() / n as f64);
            let ground: Vec<(f64, f64)> = ring.iter().map(|p| field.surface(p.0, p.1)).collect();
            // Corners, wall midpoints and the middle must all be clear of the road.
            let mut front = None;
            let mut best = f64::INFINITY;
            let mid_clear = (0..n).all(|i| {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                let mid = ((a.0 + b.0) / 2., (a.1 + b.1) / 2.);
                let Some((d, j)) = field.nearest_sample(mid.0, mid.1) else { return true };
                let length = (b.0 - a.0).hypot(b.1 - a.1);
                // Reuse the clearance query. Reject end-on walls and tiny recesses.
                if d < best && length >= 3.4 && cross(a, b, (route.x[j], route.z[j])) < -0.5 * length * d {
                    best = d;
                    front = Some(i);
                }
                outside((d, j))
            });
            let centre_blocked = inside(&ring, centre.0, centre.1) && !holes.iter().any(|h| inside(h, centre.0, centre.1)) && !clear(centre.0, centre.1);
            if f.min_height < 4.5 && (ground.iter().any(|g| g.1 < ROAD_CLEARANCE) || !ring.iter().all(|p| clear(p.0, p.1)) || !mid_clear || centre_blocked) {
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
            let building = Building {
                front,
                use_kind: if f.legacy_dimension && f.use_kind == BuildingUse::Unknown { BuildingUse::Other } else { f.use_kind },
                ground: ground.iter().map(|g| g.0).collect(),
                wall_ground,
                ring,
                appearance: f.appearance,
                holes,
                min_height: f64::from(f.min_height),
                min_level: f.min_level,
                part: f.part,
                shared_grade: None,
                height: f.height as f64,
                levels: f.levels,
                measured: f.measured,
                centre,
                radius,
                seed: (f.id ^ (f.id >> 32)) as i32,
            };
            let key = chunk_of(centre.0, centre.1);
            if building.part {
                parts.entry(key).or_default().push(out.by_chunk.get(&key).map_or(0, Vec::len));
            } else if !parts.is_empty() {
                let (x0, z0) = chunk_of(centre.0 - radius, centre.1 - radius);
                let (x1, z1) = chunk_of(centre.0 + radius, centre.1 + radius);
                let mut covered = 0.;
                let mut grade = building.grade();
                let mut wings = Vec::new();
                for x in x0..=x1 {
                    for z in z0..=z1 {
                        let Some(indices) = parts.get(&(x, z)) else { continue };
                        for &i in indices {
                            let part = &out.by_chunk[&(x, z)][i];
                            if (part.centre.0 - centre.0).hypot(part.centre.1 - centre.1) > radius + 1. {
                                continue;
                            }
                            let enclosed = part.ring.iter().all(|&p| building.contains(p.0, p.1) || (0..n).any(|j| super::scenery::to_segment(p, building.ring[j], building.ring[(j + 1) % n]) < 0.8));
                            if enclosed {
                                wings.push(((x, z), i));
                                if part.min_height == 0. {
                                    covered += part.area();
                                }
                                // All sections of a building share one reference elevation.
                                // Preserve a visible wall on the uphill side of a low wing.
                                let highest = part.ground.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                                grade = grade.max(highest + part.height.min(2.5) - part.height);
                            }
                        }
                    }
                }
                if covered >= 0.95 * building.area() {
                    for (cell, idx) in wings {
                        let wing = &mut out.by_chunk.get_mut(&cell).unwrap()[idx];
                        wing.shared_grade = Some(grade);
                        wing.appearance.retain(&building.appearance);
                    }
                    continue;
                }
            }
            out.by_chunk.entry(key).or_default().push(building);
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
            .any(|b| (x - b.centre.0).hypot(z - b.centre.1) <= b.radius + 1.5 && b.contains(x, z))
    }

    /// True if a building stands within about `reach` metres of the point.
    pub(super) fn near(&self, x: f64, z: f64, reach: f64) -> bool {
        self.near_matching(x, z, reach, |_| true)
    }

    pub(super) fn near_home(&self, x: f64, z: f64, reach: f64) -> bool {
        self.near_matching(x, z, reach, |b| b.use_kind == BuildingUse::Home)
    }

    fn near_matching(&self, x: f64, z: f64, reach: f64, accepts: impl Fn(&Building) -> bool) -> bool {
        let (cx, cz) = chunk_of(x, z);
        (cx - 1..=cx + 1)
            .flat_map(|ix| (cz - 1..=cz + 1).map(move |iz| (ix, iz)))
            .filter_map(|key| self.by_chunk.get(&key))
            .flatten()
            .any(|b| accepts(b) && (x - b.centre.0).hypot(z - b.centre.1) <= b.radius + reach)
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
                    let d =
                        if b.contains(at.0, at.1) { 0.0 } else { (0..b.ring.len()).map(|i| super::scenery::to_segment(at, b.ring[i], b.ring[(i + 1) % b.ring.len()])).fold(f64::INFINITY, f64::min) };
                    if d < closest {
                        closest = d;
                        grade = b.grade();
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
            let mean = b.grade();
            // OSM height includes the roof, building:levels excludes it.
            // Keep space for valid mapped storeys even on a steep site.
            let area = signed_area(&b.ring);
            let envelope = (mean + b.height).max(highest + b.height.min(2.5));
            let floors = b.levels.unwrap_or(1).saturating_sub(b.min_level).max(1);
            let max_rise = if b.measured { (b.height - b.min_height - 2. * f64::from(floors)).min(envelope - highest - 2.) } else { 150. };
            // The plane clipper follows recesses on modest house outlines.
            // Avoid guessing a single ridge over a complex block or a raised part.
            let home = b.use_kind == BuildingUse::Home || (b.use_kind == BuildingUse::Unknown && !b.measured && n == 4);
            let infer_pitch = home && !b.part && (4..=16).contains(&n) && area < 450. && b.height <= 10. && floors <= 3;
            let pitched = if b.holes.is_empty() { super::appearance::Roof::plan(b.appearance, &b.ring, infer_pitch, max_rise) } else { None };
            let rise = if b.measured { pitched.as_ref().map_or(0., |r| r.rise) } else { 0. };
            let top = envelope - rise;
            let (levels, pitch) = b.window_rows(b.height - rise);
            let linear = |c: [f64; 3], k: f64| c.map(|v| ((v * k).clamp(0.0, 1.0)).powf(2.2) as f32);
            // A slight per-building brightness shift keeps a terrace from reading as one slab.
            let shade = 0.92 + hash2(b.seed, 7) * 0.16;
            let variant = hash2(b.seed, 1);
            let (finish, bay_width) = match b.use_kind {
                BuildingUse::Home => (b.appearance.home_wall((variant * 5.) as usize), 4.0 + hash2(b.seed, 3) * 0.8),
                BuildingUse::Hall => (b.appearance, 5.5),
                _ => (b.appearance, BAY),
            };
            let wall = finish.wall_colour(WALLS[(variant * WALLS.len() as f64) as usize % WALLS.len()]);
            let roof = if area > 600.0 { ROOFS[3] } else { ROOFS[(hash2(b.seed, 2) * 3.0) as usize % 3] };
            // Darker at the foot, lighter at the eaves: cheap depth without textures.
            let (wall_top, wall_base, roof) = (linear(wall, shade), linear(wall, shade * 0.8), linear(b.appearance.roof_colour(roof), shade));

            let at = |p: (f64, f64), y: f64| [p.0, y, p.1];
            if b.min_height > 0. {
                horizontal_face(&mut mesh, b, mean + b.min_height, wall_base, -1.);
            }
            for (ring_idx, ring) in std::iter::once(&b.ring).chain(&b.holes).enumerate() {
                for i in 0..ring.len() {
                    let (a, c) = (ring[i], ring[(i + 1) % ring.len()]);
                    // Near roads the final lattice has been cut or filled since the
                    // footprint was loaded. Keep the sill above its rendered wall grade.
                    let length = (c.0 - a.0).hypot(c.1 - a.1);
                    let steps = (length / (WALL_GROUND_SPACING * 0.5)).ceil().max(1.0) as usize;
                    let (low, high) = (0..=steps).fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), j| {
                        let t = j as f64 / steps as f64;
                        let p = (a.0 + (c.0 - a.0) * t, a.1 + (c.1 - a.1) * t);
                        let fallback = if ring_idx == 0 { b.wall_ground[i] } else { (mean, mean) };
                        let (lo, hi) = terrain(p).map_or(fallback, |y| (y, y));
                        (low.min(lo), high.max(hi))
                    });
                    let base = if b.min_height > 0. { mean + b.min_height } else { low - 1.5 };
                    let blank = b.use_kind == BuildingUse::Utility || (matches!(b.use_kind, BuildingUse::Home | BuildingUse::Hall) && length < 2.4);
                    let window_base = if blank { top } else { facade_bottom(top, high.max(base), pitch, levels) };
                    // The ring has positive area in (x, z), which puts "outside" on this side of each edge.
                    let out = [c.1 - a.1, 0.0, a.0 - c.0];
                    let sill_shade = ((window_base - base) / (top - base)).clamp(0.0, 1.0);
                    let wall_sill = linear(wall, shade * (0.8 + 0.2 * sill_shade));
                    let plain = if blank { [finish.wall_offset(0.) + PLAIN[0], PLAIN[1]] } else { PLAIN };
                    mesh.triangle([at(a, base), at(c, base), at(c, window_base)], out, [wall_base, wall_base, wall_sill], [plain; 3]);
                    mesh.triangle([at(a, base), at(c, window_base), at(a, window_base)], out, [wall_base, wall_sill, wall_sill], [plain; 3]);
                    let bays = (length / bay_width).round().max(1.0) as f32;
                    if ring_idx == 0 && b.front == Some(i) {
                        frontage::draw(&mut mesh, b, [a, c], [low, high, top], [f64::from(bays), pitch, window_base], roof);
                    }
                    if window_base < top {
                        // A whole number of window bays per wall. Floor rows stay horizontal and
                        // aligned at the corners, independently of the visible foundation height.
                        let down = ((top - window_base) / pitch) as f32;
                        let u = finish.wall_offset(bays);
                        mesh.triangle([at(a, window_base), at(c, window_base), at(c, top)], out, [wall_sill, wall_sill, wall_top], [[u, down], [u + bays, down], [u + bays, 0.0]]);
                        mesh.triangle([at(a, window_base), at(c, top), at(a, top)], out, [wall_sill, wall_top, wall_top], [[u, down], [u + bays, 0.0], [u, 0.0]]);
                    }
                }
            }

            let up = [0.0, 1.0, 0.0];
            if !b.holes.is_empty() {
                courtyard_roof(&mut mesh, b, top, roof);
            } else if let Some(pitched) = pitched {
                pitched.draw(&mut mesh, &b.ring, top, roof, wall_top);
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
    fn home_roofs_follow_recesses_but_leave_courtyards_and_measured_limits_intact() {
        let ring = vec![(0., 0.), (12., 0.), (12., 5.), (7., 5.), (7., 10.), (0., 10.)];
        let draw = |use_kind, measured, holes| {
            let b =
                Building { use_kind, measured, holes, ground: vec![0.; ring.len()], wall_ground: vec![(0., 0.); ring.len()], ring: ring.clone(), height: 7., levels: Some(2), ..Default::default() };
            Buildings { by_chunk: HashMap::from([((0, 0), vec![b])]), ..Default::default() }.mesh(0, 0)
        };
        let peak = |m: &BuildingMesh| m.positions.chunks_exact(3).map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max);
        let mesh = draw(BuildingUse::Home, false, vec![]);
        assert!((7.1..=10.2).contains(&peak(&mesh)));
        for tri in mesh.positions.chunks_exact(9) {
            let (x, z) = ((tri[0] + tri[3] + tri[6]) / 3., (tri[2] + tri[5] + tri[8]) / 3.);
            assert!(x <= 7. || z <= 5.);
        }
        let measured = draw(BuildingUse::Home, true, vec![]);
        assert_eq!(peak(&measured), 7.);
        assert!(measured.normals.chunks_exact(3).any(|n| n[1] > 0. && n[1] < 0.99));
        assert_eq!(peak(&draw(BuildingUse::Apartments, false, vec![])), 7.);
        let courtyard = vec![(1., 1.), (1., 3.), (3., 3.), (3., 1.)];
        assert_eq!(peak(&draw(BuildingUse::Home, false, vec![courtyard])), 7.);
    }

    #[test]
    fn three_storeys_and_measured_height_take_precedence_over_the_industrial_default() {
        let building = |height, levels| Footprint::from_osm(42, Vec::new(), height, levels, "industrial");
        assert_eq!(building(None, None).height, 8.0);
        assert_eq!(building(None, Some(3.)).height, 10.0);
        let measured = building(Some(12.5), Some(3.));
        assert_eq!((measured.height, measured.levels, measured.measured), (12.5, Some(3), true));
        assert_eq!(building(Some(0.), Some(3.)).height, 10.0);
        assert_eq!(building(None, Some(60.)).height, 181.0);
        assert_eq!(building(Some(195.), None).height, 195.0);
    }

    #[test]
    fn overpass_runtime_error_is_not_an_empty_stretch() {
        assert!(parse_overpass(r#"{"remark":"runtime error: timeout","elements":[]}"#).is_err());
        assert_eq!(parse_overpass(r#"{"remark":"","elements":[]}"#).unwrap(), Vec::new());
    }

    #[test]
    fn mapped_dimensions_survive_cache_and_control_rows_on_flat_and_sloping_walls() {
        let reply = r#"{"elements":[{"id":42,"tags":{"height":"12 m","building:levels":"2"},
            "geometry":[{"lat":0,"lon":0},{"lat":0,"lon":1},{"lat":1,"lon":1},{"lat":0,"lon":0}]}]}"#;
        let footprint = parse_overpass(reply).unwrap().pop().unwrap();
        let cached: Footprint = serde_json::from_str(&serde_json::to_string(&footprint).unwrap()).unwrap();
        assert_eq!((cached.height, cached.levels, cached.measured), (12., Some(2), true));
        let old: Footprint = serde_json::from_str(r#"{"id":42,"height":18.5,"ring":[]}"#).unwrap();
        assert_eq!((old.height, old.levels, old.measured), (18.5, None, false));

        let mesh = |height: f32, levels, grade| {
            let b = Building {
                ring: vec![(0., 0.), (10., 0.), (10., 20.), (0., 20.)],
                ground: vec![100.; 4],
                wall_ground: vec![(100., 100.); 4],
                height: height.into(),
                measured: cached.measured,
                levels,
                centre: (5., 10.),
                radius: 12.,
                seed: 1,
                ..Default::default()
            };
            let buildings = Buildings { by_chunk: HashMap::from([((0, 0), vec![b])]), count: 1, ..Default::default() };
            buildings.mesh_on(0, 0, |(x, _)| Some(100. + grade * x))
        };
        let row_count = |mesh: &BuildingMesh| mesh.uvs.chunks_exact(2).map(|uv| uv[1]).fold(0.0, f32::max);
        let flat = mesh(cached.height, cached.levels, 0.);
        assert_eq!(row_count(&flat), 2.);
        assert_eq!(flat.positions.chunks_exact(3).map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max), 112.);
        let slope = mesh(cached.height, cached.levels, 0.4);
        assert_eq!(row_count(&slope), 2.);
        for (p, uv) in slope.positions.chunks_exact(3).zip(slope.uvs.chunks_exact(2)) {
            if uv != PLAIN {
                assert!(p[1] >= 100.15 + 0.4 * p[0]);
                assert!(((112. - p[1]) / 5.925 - uv[1]).abs() < 1e-5);
            }
        }
        // A 9 m building cannot fit 12 storeys. Use the same physical
        // envelope and default spacing as a building with no storey tag.
        assert_eq!(mesh(9., Some(12), 0.).uvs, mesh(9., None, 0.).uvs);
        assert_eq!(row_count(&mesh(9., Some(12), 0.)).round(), 3.);
    }

    #[test]
    fn unclassified_outlines_do_not_gain_floors_from_location_or_area() {
        let building = |width: f64, depth: f64, east: f64| {
            let ring = [(0., 0.), (width, 0.), (width, depth), (0., depth), (0., 0.)].map(|(x, z)| [z / 111_195., (x + east) / 111_195.]).to_vec();
            Footprint { id: 8, ring, ..Default::default() }
        };
        let mut block = building(15., 100., 125.);
        let expected = block.estimated_height();
        block.id = 42;
        block.ring.reverse();
        assert_eq!(block.estimated_height(), expected);
        assert_eq!(expected, 7.);
        assert_eq!(building(40., 40., 125.).estimated_height(), 7.);
        assert_eq!(building(5., 6., 0.).estimated_height(), 4.);
        let mut heights: Vec<_> = (0..20).map(|i| building(15., 100., f64::from(i) * 30.).estimated_height() as i32).collect();
        heights.sort_unstable();
        heights.dedup();
        assert_eq!(heights, [7]);
    }

    #[test]
    fn home_and_utility_facades_keep_surveyed_finishes_and_apartment_rows() {
        let draw = |use_kind, appearance, seed| {
            let building = Building {
                use_kind,
                appearance,
                seed,
                ring: vec![(0., 0.), (16., 0.), (16., 8.), (0., 8.)],
                ground: vec![0.; 4],
                wall_ground: vec![(0., 0.); 4],
                height: 16.,
                levels: Some(5),
                ..Default::default()
            };
            Buildings { by_chunk: HashMap::from([((0, 0), vec![building])]), ..Default::default() }.mesh(0, 0)
        };
        let face = |mesh: &BuildingMesh| {
            let mut rows = 0_f32;
            let mut bays = 0_f32;
            for (p, t) in mesh.positions.chunks_exact(9).zip(mesh.uvs.chunks_exact(6)) {
                if p[2] == 0. && p[5] == 0. && p[8] == 0. && t[1].max(t[3]).max(t[5]) > 0.5 {
                    bays = bays.max(t[0].max(t[2]).max(t[4]) - t[0].min(t[2]).min(t[4]));
                    rows = rows.max(t[1].max(t[3]).max(t[5]));
                }
            }
            (bays, rows)
        };
        let plain = Appearance::default();
        let home = draw(BuildingUse::Home, plain, 7);
        let same = draw(BuildingUse::Home, plain, 7);
        assert_eq!((home.uvs.as_slice(), home.colors.as_slice()), (same.uvs.as_slice(), same.colors.as_slice()));
        let apartments = draw(BuildingUse::Apartments, plain, 7);
        assert_eq!(face(&apartments), (5., 5.));
        assert!(face(&home).0 < 5.);
        assert_ne!(home.colors, apartments.colors);
        assert_eq!(face(&draw(BuildingUse::Utility, plain, 7)), (0., 0.));
        assert_eq!(face(&draw(BuildingUse::Hall, plain, 7)), (3., 5.));
        let hall = Building { use_kind: BuildingUse::Hall, ..Default::default() };
        assert_eq!(hall.window_rows(8.), (Some(1), STOREY));

        let tagged = Appearance::from_tags(&HashMap::from([("building:colour".into(), "#f00".into()), ("building:material".into(), "stone".into())]));
        for use_kind in [BuildingUse::Home, BuildingUse::Utility] {
            let mesh = draw(use_kind, tagged, 7);
            assert!(mesh.uvs.chunks_exact(2).any(|uv| (uv[0] + 2048.).abs() < 0.1));
            assert!(mesh.colors.chunks_exact(3).any(|c| c[0] > 0.5 && c[1] == 0. && c[2] == 0.));
        }
    }

    #[test]
    fn sloping_walls_have_windowless_foundations_and_aligned_storeys() {
        let ring = vec![(0.0, 0.0), (40.0, 0.0), (40.0, 20.0), (0.0, 20.0)];
        let b = Building {
            ring,
            ground: vec![100.0, 106.0, 106.0, 100.0],
            wall_ground: vec![(100.0, 107.0), (106.0, 106.0), (100.0, 106.0), (100.0, 100.0)],
            height: 12.0,
            levels: None,
            measured: false,
            centre: (20.0, 10.0),
            radius: 25.0,
            seed: 1,
            ..Default::default()
        };
        let buildings = Buildings { by_chunk: HashMap::from([((0, 0), vec![b])]), count: 1, ..Default::default() };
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
