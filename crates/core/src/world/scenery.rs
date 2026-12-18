//! Scenery from OpenStreetMap other than buildings: forests, water, and where
//! roads and railways run over bridges or through tunnels. This module holds
//! the map data as fetched, and works out what it means for a given route —
//! which lattice points are wooded or under water, which stretches of the
//! route are on a bridge or in a tunnel, and what passes overhead.

use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use super::height::{BRIDGE, OPEN, TUNNEL};
use super::mvt::{MapTile, MAP_ZOOM};
use super::surface::StreetAppearance;
use super::{CELLS, CHUNK};
use crate::gpx::Route;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum AreaKind {
    Residential,
    Industrial,
    Farmyard,
    Allotments,
    Forest,
    Park,
    Grass,
    Water,
}

/// A mapped area as `[lat, lon]` rings. A point is in the area if an odd number
/// of rings enclose it, which takes care of clearings and islands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub kind: AreaKind,
    pub rings: Vec<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum WaterwayKind {
    River,
    Canal,
    Stream,
}

/// A watercourse mapped as a centre line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Waterway {
    pub kind: WaterwayKind,
    pub line: Vec<[f64; 2]>,
}

/// What sort of road, path or railway a mapped line is. In the order they are painted:
/// where two meet, the later one lies on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RoadKind {
    /// An unsurfaced footpath or bridleway.
    Path,
    /// A pedestrian footway.
    Footway,
    /// A flight of steps.
    Steps,
    /// A separately mapped bicycle path.
    Cycleway,
    /// A farm or forest track.
    Track,
    /// A pedestrian street.
    Pedestrian,
    /// Driveways, car-park aisles and the like.
    Service,
    /// Residential streets and country lanes.
    Minor,
    /// Primary and secondary roads, with lines painted on them.
    Main,
    /// Motorways and trunk roads.
    Major,
    Tram,
    Rail,
}

impl RoadKind {
    /// Width in metres of the surface: tarmac, gravel, or the ballast under a track.
    pub fn width(self) -> f64 {
        match self {
            RoadKind::Path => 1.2,
            RoadKind::Footway | RoadKind::Steps => 1.8,
            RoadKind::Cycleway => 2.5,
            RoadKind::Track => 2.8,
            RoadKind::Pedestrian => 4.0,
            RoadKind::Service => 3.6,
            RoadKind::Minor => 6.0,
            RoadKind::Main => 7.5,
            RoadKind::Major => 10.5,
            RoadKind::Tram => 2.6,
            RoadKind::Rail => 3.4,
        }
    }

    pub fn is_rail(self) -> bool {
        matches!(self, RoadKind::Tram | RoadKind::Rail)
    }

    pub fn is_path(self) -> bool {
        matches!(self, RoadKind::Path | RoadKind::Footway | RoadKind::Steps | RoadKind::Cycleway)
    }

    /// Whether it is built level across, cut into a hillside and carried on embankments. Paths,
    /// footways and driveways follow the ground as it is.
    pub(super) fn banked(self) -> bool {
        matches!(self, RoadKind::Track | RoadKind::Minor | RoadKind::Main | RoadKind::Major | RoadKind::Rail)
    }

    /// Whether the surface has an edge line each side and a broken one down the middle.
    pub(super) fn marked(self) -> bool {
        matches!(self, RoadKind::Main | RoadKind::Major)
    }

    /// Surface colour, in sRGB.
    pub(super) fn colour(self) -> [f64; 3] {
        match self {
            RoadKind::Path => [0.56, 0.50, 0.38],
            RoadKind::Footway => [0.60, 0.59, 0.56],
            RoadKind::Steps => [0.51, 0.50, 0.48],
            RoadKind::Cycleway => [0.30, 0.31, 0.33],
            RoadKind::Track => [0.53, 0.48, 0.38],
            RoadKind::Pedestrian => [0.64, 0.62, 0.58],
            RoadKind::Service => [0.29, 0.30, 0.32],
            RoadKind::Minor | RoadKind::Main | RoadKind::Major => [0.24, 0.25, 0.27],
            RoadKind::Tram => [0.38, 0.38, 0.39],
            RoadKind::Rail => [0.45, 0.41, 0.37],
        }
    }
}

/// A road, path or railway on the ground, as a `[lat, lon]` centre line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Road {
    pub kind: RoadKind,
    /// One carriageway of a divided road, a slip road, or part of a roundabout.
    #[serde(default)]
    pub oneway: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bicycle: Option<super::surface::BicycleAccess>,
    pub line: Vec<[f64; 2]>,
}

/// A stretch of road or railway that is on a bridge or (if `tunnel`) in a tunnel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crossing {
    pub tunnel: bool,
    pub kind: RoadKind,
    pub line: Vec<[f64; 2]>,
}

impl Crossing {
    /// Overall width in metres of a bridge that carries this: the surface plus a kerb and parapet each side.
    fn width(&self) -> f64 {
        self.kind.width() + 2.0
    }
}

/// The map data for a route's surroundings, as cached.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Scenery {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub utilities: Vec<super::Utility>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<super::StreetObject>,
    /// The vector tiles (x, y at `MAP_ZOOM`) this was read from; outside them nothing is known.
    pub tiles: Vec<[u32; 2]>,
    pub areas: Vec<Area>,
    pub waterways: Vec<Waterway>,
    pub crossings: Vec<Crossing>,
    /// Everything else in the road and rail network: the parts that simply lie on the ground.
    #[serde(default)]
    pub roads: Vec<Road>,
    /// Place names and points of interest.
    #[serde(default)]
    pub labels: Vec<super::mvt::Label>,
    /// The roads along the route with their surface and width tags (from the Overpass API, not the tiles).
    #[serde(default)]
    pub ways: Vec<super::surface::MappedWay>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub infrastructure: Vec<super::Infrastructure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paving: Vec<super::Paving>,
    /// Hedges, walls and fences mapped near the route (from the Overpass API, with the road tags).
    #[serde(default)]
    pub boundaries: Vec<super::fields::MappedBoundary>,
    /// `WAY_TAGS` once `ways` was asked for successfully (an empty answer is then a real one); 0 if not.
    #[serde(default)]
    pub way_tags: u32,
    /// Explicitly mapped ford locations from the same Overpass data as the road tags.
    #[serde(default)]
    pub mapped_fords: Vec<[f64; 2]>,
}

impl Scenery {
    /// Adds what one tile held. The tile's buildings are not scenery and are left for the caller.
    pub fn add(&mut self, tx: u32, ty: u32, tile: &mut MapTile) {
        self.tiles.push([tx, ty]);
        self.areas.append(&mut tile.areas);
        self.waterways.append(&mut tile.waterways);
        self.crossings.append(&mut tile.crossings);
        self.roads.append(&mut tile.roads);
        self.labels.append(&mut tile.labels);
    }
}

/// Lattice spacing: the terrain mesh's own vertex spacing.
const CELL: f64 = CHUNK / CELLS as f64;

/// One bit per terrain lattice point, stored per chunk.
#[derive(Default)]
pub(super) struct Mask {
    chunks: HashMap<(i32, i32), [u32; CELLS]>,
}

impl Mask {
    fn set(&mut self, i: i32, j: i32) {
        let n = CELLS as i32;
        self.chunks.entry((i.div_euclid(n), j.div_euclid(n))).or_insert([0; CELLS])[j.rem_euclid(n) as usize] |= 1 << i.rem_euclid(n);
    }

    /// Whether lattice point `(i, j)` — at `(i, j) × CELL` metres — is set.
    pub fn get(&self, i: i32, j: i32) -> bool {
        let n = CELLS as i32;
        self.chunks.get(&(i.div_euclid(n), j.div_euclid(n))).is_some_and(|rows| rows[j.rem_euclid(n) as usize] >> i.rem_euclid(n) & 1 == 1)
    }

    /// As `get`, for the lattice point nearest a position in metres.
    pub fn at(&self, x: f64, z: f64) -> bool {
        self.get((x / CELL).round() as i32, (z / CELL).round() as i32)
    }

    /// True if chunk `(cx, cz)` or any neighbour has a point set.
    pub fn touches(&self, cx: i32, cz: i32) -> bool {
        (cx - 1..=cx + 1).any(|ix| (cz - 1..=cz + 1).any(|iz| self.chunks.contains_key(&(ix, iz))))
    }

    /// Sets every lattice point inside the area bounded by `rings` (even–odd rule), by scanline.
    fn fill(&mut self, rings: &[Vec<(f64, f64)>]) {
        // Where each lattice row crosses the outline.
        let mut rows: HashMap<i32, Vec<f64>> = HashMap::new();
        for ring in rings {
            for k in 0..ring.len() {
                let (a, b) = (ring[k], ring[(k + 1) % ring.len()]);
                let (lo, hi) = if a.1 <= b.1 { (a, b) } else { (b, a) };
                // Half-open in z, so a vertex shared by two edges counts once.
                for j in (lo.1 / CELL).ceil() as i32..(hi.1 / CELL).ceil() as i32 {
                    let t = (j as f64 * CELL - lo.1) / (hi.1 - lo.1);
                    rows.entry(j).or_default().push(lo.0 + (hi.0 - lo.0) * t);
                }
            }
        }
        for (j, mut xs) in rows {
            xs.sort_by(f64::total_cmp);
            for span in xs.chunks_exact(2) {
                for i in (span[0] / CELL).ceil() as i32..=(span[1] / CELL).floor() as i32 {
                    self.set(i, j);
                }
            }
        }
    }
}

/// A short piece of a watercourse drawn as a ribbon: its two ends, the sideways
/// direction at each (so pieces join without gaps at bends), and half its width.
pub(super) struct Strip {
    pub a: (f64, f64),
    pub b: (f64, f64),
    pub na: (f64, f64),
    pub nb: (f64, f64),
    pub half: f64,
}

/// A short piece of a road other than the route's own, to be laid on the terrain:
/// its corners (left and right at the start, right and left at the end, mitred at
/// bends) and how far along its road each end is.
pub(super) struct RoadStrip {
    pub a: (f64, f64),
    pub b: (f64, f64),
    pub corners: [(f64, f64); 4],
    pub along: (f64, f64),
    pub half: f64,
    pub kind: RoadKind,
    /// One of the two steel rails of a railway, rather than the bed it lies on.
    pub steel: bool,
    /// Close enough to the route that it may run into it.
    pub joins: bool,
    /// Traffic runs one way, so there is no line down the middle.
    pub oneway: bool,
    /// Number of lanes used to draw interior separators.
    pub lanes: Option<u8>,
    pub appearance: StreetAppearance,
    /// Connected ground road and segment used for the longitudinal profile.
    pub profile_segment: Option<(usize, usize)>,
    /// The white that shows along each edge of a main road. A main road is drawn twice: first
    /// this, full width, then its tarmac a little narrower on top. Where main roads merge or
    /// cross, the tarmac of each covers the other's edge, so lines run only round the outside.
    pub casing: bool,
    /// Not a length of road but a round patch of its surface centred on `a`, which fills
    /// the corner where roads meet at an angle.
    pub cap: bool,
}

impl RoadStrip {
    /// Where this comes in the order of painting: lesser ways first; then every main road's
    /// edge lines before any main road's tarmac; rails last. Within each, corner patches go
    /// under lengths of road.
    fn layer(&self) -> (u8, u8, bool, bool) {
        let rank = self.kind as u8;
        let main = RoadKind::Main as u8;
        match (self.kind.marked(), self.casing) {
            (true, true) => (main, 0, false, !self.cap),
            (true, false) => (main, 1 + (rank - main), false, !self.cap),
            _ => (rank, 0, self.steel, !self.cap),
        }
    }
}

/// What `Scene::beside_route` finds: the nearest point of the route's centre line.
pub(super) struct Kerb {
    pub segment: usize,
    pub progress: f64,
    /// Distance from the centre line.
    pub d: f64,
    /// Half the route's road width there.
    pub half: f64,
    /// The route's elevation there.
    pub level: f64,
    pub foot: (f64, f64),
    /// Unit direction of the route there.
    pub heading: (f64, f64),
}

/// A separate mapped span, possibly sharing the ridden bridge.
pub struct Deck {
    /// Centre line in local metres, with points close enough together to follow the ground at each end.
    pub line: Vec<(f64, f64)>,
    pub kind: RoadKind,
    pub(super) width: f64,
    pub(super) lanes: Option<u8>,
    pub(super) shared_span: Option<(usize, usize)>,
    pub(super) platform: Option<usize>,
}

/// An OSM bridge outline and the axis carrying its longitudinal grade.
pub(super) struct BridgePlatform {
    pub ring: Vec<(f64, f64)>,
    pub axis: [(f64, f64); 2],
    pub ridden: Option<(usize, usize)>,
    pub reach: f64,
    pub approaches: Vec<[(f64, f64); 4]>,
    pub tracks: bool,
}

/// Something carried over the route: a road or railway on a bridge, or the
/// ground above a tunnel too short to be worth boring through a hillside.
pub struct Overbridge {
    /// Centre line in local metres.
    pub line: Vec<(f64, f64)>,
    pub width: f64,
    /// Elevation of the underside.
    pub deck: f64,
    pub rail: bool,
}

/// What the scenery along a route amounts to, for the ride screen to report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneryCounts {
    pub forests: usize,
    pub waters: usize,
    pub bridges: usize,
    pub tunnels: usize,
    pub overbridges: usize,
    /// Other roads, paths and railways drawn, and how many of their bridges.
    pub roads: usize,
    pub road_bridges: usize,
    /// Places where the route's trail fords a stream.
    pub fords: usize,
    /// Hedges, walls and fences mapped near the route.
    pub boundaries: usize,
}

/// Scenery placed in a route's local frame.
#[derive(Default)]
pub struct Scene {
    pub(super) utilities: super::utilities::Grid,
    pub(super) stairs: super::stairs::Stairs,
    pub(super) paving: super::paving::PavingMap,
    pub(super) objects: super::objects::Objects,
    pub(super) quays: super::quays::Quays,
    road_ride: bool,
    pub(super) residential: Mask,
    pub(super) industrial: Mask,
    pub(super) allotments: Mask,
    pub(super) forest: Mask,
    pub(super) park: Mask,
    pub(super) grass: Mask,
    pub(super) water: Mask,
    pub(super) strips: HashMap<(i32, i32), Vec<Strip>>,
    pub(super) road_strips: Vec<RoadStrip>,
    pub(super) road_marks: super::roads::RoadMarks,
    pub(super) marked_crossings: Vec<Vec<(f64, f64)>>,
    pub(super) profile_junctions: Vec<(f64, f64)>,
    pub(super) profile_lines: Vec<Vec<(f64, f64)>>,
    /// Per chunk, the road strips that reach into it, in painting order.
    road_index: HashMap<(i32, i32), Vec<u32>>,
    /// Route samples on a fine grid, for finding where other roads meet the route.
    route_cells: HashMap<(i32, i32), Vec<u32>>,
    pub decks: Vec<Deck>,
    pub(super) platforms: Vec<BridgePlatform>,
    tiles: HashSet<(u32, u32)>,
    pub overbridges: Vec<Overbridge>,
    /// `OPEN`, `BRIDGE` or `TUNNEL` per route sample.
    pub kinds: Vec<u8>,
    /// What the route's road is made of, per route sample.
    pub surfaces: Vec<super::surface::Surface>,
    /// How wide the route's road is (the carriageway, in metres), per route sample.
    pub widths: Vec<f64>,
    /// Whether the route's road is a main road with a centre line, per route sample.
    pub marked: Vec<bool>,
    /// Reserved lane widths on the left and right in the direction of the ride.
    pub(super) cycle_lanes: Vec<[Option<f64>; 2]>,
    pub(super) appearance: Vec<super::surface::StreetAppearance>,
    pub(super) paint_lanes: Vec<Option<u8>>,
    pub(super) sidewalks: Vec<[Option<super::Sidewalk>; 2]>,
    pub(super) rider_offsets: Vec<f64>,
    /// Where the route is on a trail rather than a road, per route sample.
    pub trails: Vec<Option<super::surface::Trail>>,
    /// The trail's cross-slope (rise per metre across) per route sample: berms on tight turns.
    pub banks: Vec<f64>,
    /// The route samples where a trail fords a stream, in order.
    pub fords: Vec<usize>,
    /// Stretches of the route with something overhead, as `[from, to]` in metres along it.
    pub covered: Vec<[f64; 2]>,
    /// Mapped hedges, walls and fences, per chunk (a piece belongs to the chunk holding its middle).
    pub(super) boundaries: HashMap<(i32, i32), Vec<super::fields::Run>>,
    /// Squares `BOUNDARY_CELL` wide that a mapped boundary passes through: no made-up fields near them.
    boundary_cells: HashSet<(i32, i32)>,
    /// Surveyed entrance centres and half widths, including gates on chunk seams.
    gates: HashMap<(i32, i32), Vec<(f64, f64, f64)>>,
    pub counts: SceneryCounts,
}

/// Made-up field boundaries keep a square or so this wide away from mapped ones.
const BOUNDARY_CELL: f64 = 25.0;

/// The route must run this close to a mapped bridge or tunnel, and this nearly parallel to it, to be on it.
const MATCH_M: f64 = 9.0;
const MATCH_COS: f64 = 0.85;
/// A tunnel shorter than this is drawn as passing under a bridge rather than through a hill.
const SHORT_TUNNEL_M: f64 = 50.0;
/// Clear height under anything that crosses overhead.
pub(super) const HEADROOM: f64 = 5.4;
const HASH: f64 = 60.0;

fn bucket(x: f64, z: f64) -> (i32, i32) {
    ((x / HASH).floor() as i32, (z / HASH).floor() as i32)
}

/// Distance from a point to a line segment.
pub(super) fn to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let q = nearest_on_segment(p, a, b);
    (p.0 - q.0).hypot(p.1 - q.1)
}

/// The point on segment `a→b` nearest to `p`.
pub(super) fn nearest_on_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dz) / (dx * dx + dz * dz).max(1e-12)).clamp(0.0, 1.0);
    (a.0 + dx * t, a.1 + dz * t)
}

/// Where segment `a→b` crosses `c→d`, as the fraction along `a→b`.
pub(super) fn crossing(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> Option<f64> {
    let (r, s) = ((b.0 - a.0, b.1 - a.1), (d.0 - c.0, d.1 - c.1));
    let denom = r.0 * s.1 - r.1 * s.0;
    if denom.abs() < 1e-12 {
        return None;
    }
    let t = ((c.0 - a.0) * s.1 - (c.1 - a.1) * s.0) / denom;
    let u = ((c.0 - a.0) * r.1 - (c.1 - a.1) * r.0) / denom;
    ((0.0..=1.0).contains(&t) && (0.0..=1.0).contains(&u)).then_some(t)
}

/// Runs of equal values as `(value, first index, last index)`.
pub(super) fn runs(kinds: &[u8]) -> Vec<(u8, usize, usize)> {
    let mut out: Vec<(u8, usize, usize)> = Vec::new();
    for (i, &k) in kinds.iter().enumerate() {
        match out.last_mut() {
            Some(run) if run.0 == k => run.2 = i,
            _ => out.push((k, i, i)),
        }
    }
    out
}

type MappedStructure = (u8, RoadKind, Vec<(f64, f64)>);

/// Marks which route samples are on a mapped bridge or in a mapped tunnel.
fn classify(route: &Route, lines: &[MappedStructure]) -> (Vec<u8>, Vec<Option<RoadKind>>) {
    let mut hash: HashMap<(i32, i32), Vec<(usize, usize)>> = HashMap::new();
    for (l, (_, _, line)) in lines.iter().enumerate() {
        for s in 0..line.len().saturating_sub(1) {
            let (a, b) = (bucket(line[s].0, line[s].1), bucket(line[s + 1].0, line[s + 1].1));
            for ix in a.0.min(b.0)..=a.0.max(b.0) {
                for iz in a.1.min(b.1)..=a.1.max(b.1) {
                    hash.entry((ix, iz)).or_default().push((l, s));
                }
            }
        }
    }
    let mut kinds = vec![OPEN; route.n];
    let mut road_kinds = vec![None; route.n];
    if hash.is_empty() {
        return (kinds, road_kinds);
    }
    for i in 0..route.n {
        let (before, after) = (i.saturating_sub(1), (i + 1).min(route.n - 1));
        let (tx, tz) = (route.x[after] - route.x[before], route.z[after] - route.z[before]);
        let p = (route.x[i], route.z[i]);
        let (cx, cz) = bucket(p.0, p.1);
        let mut best = MATCH_M;
        for ix in cx - 1..=cx + 1 {
            for iz in cz - 1..=cz + 1 {
                for &(l, s) in hash.get(&(ix, iz)).map_or(&[][..], |v| v) {
                    let (kind, road_kind, line) = &lines[l];
                    let (a, b) = (line[s], line[s + 1]);
                    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
                    let parallel = (tx * dx + tz * dz).abs() / (tx.hypot(tz) * dx.hypot(dz)).max(1e-9);
                    let d = to_segment(p, a, b);
                    if parallel >= MATCH_COS && d < best {
                        best = d;
                        kinds[i] = *kind;
                        road_kinds[i] = Some(*road_kind);
                    }
                }
            }
        }
    }
    // GPS tracks wander: close short gaps in a bridge or tunnel, then drop anything left that is a single sample.
    let found = runs(&kinds);
    for w in found.windows(3) {
        if w[1].0 == OPEN && w[0].0 == w[2].0 && w[1].2 - w[1].1 < 3 {
            kinds[w[1].1..=w[1].2].fill(w[0].0);
            let before = road_kinds[w[0].2];
            if before == road_kinds[w[2].1] {
                road_kinds[w[1].1..=w[1].2].fill(before);
            }
        }
    }
    for (k, from, to) in runs(&kinds) {
        if k != OPEN && to == from {
            kinds[from] = OPEN;
            road_kinds[from] = None;
        }
    }
    (kinds, road_kinds)
}

/// Joins lines that meet end to end. Tiles cut a bridge that spans their border in two.
fn join(mut lines: Vec<(Crossing, Vec<(f64, f64)>)>) -> Vec<(Crossing, Vec<(f64, f64)>)> {
    let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) < 2.5;
    let mut i = 0;
    while i < lines.len() {
        let mut grew = false;
        for j in i + 1..lines.len() {
            if lines[i].0.kind != lines[j].0.kind {
                continue;
            }
            let (head, tail) = (lines[i].1[0], *lines[i].1.last().unwrap());
            let (other_head, other_tail) = (lines[j].1[0], *lines[j].1.last().unwrap());
            let mut other = lines[j].1.clone();
            if close(tail, other_head) {
                lines[i].1.extend(other);
            } else if close(tail, other_tail) {
                other.reverse();
                lines[i].1.extend(other);
            } else if close(head, other_tail) {
                other.extend(std::mem::take(&mut lines[i].1));
                lines[i].1 = other;
            } else if close(head, other_head) {
                other.reverse();
                other.extend(std::mem::take(&mut lines[i].1));
                lines[i].1 = other;
            } else {
                continue;
            }
            lines.swap_remove(j);
            grew = true;
            break;
        }
        if !grew {
            i += 1;
        }
    }
    lines
}

/// Which route samples run along a mapped bridge (`BRIDGE`) or tunnel (`TUNNEL`), from
/// their position alone — usable before the route has any elevation.
pub fn route_structures(route: &Route, scenery: &Scenery) -> Vec<u8> {
    classified_structures(route, scenery).0
}

fn classified_structures(route: &Route, scenery: &Scenery) -> (Vec<u8>, Vec<Option<RoadKind>>) {
    let roads: Vec<_> = scenery
        .crossings
        .iter()
        .filter(|c| !c.kind.is_rail() && c.line.len() >= 2)
        .map(|c| (if c.tunnel { TUNNEL } else { BRIDGE }, c.kind, c.line.iter().map(|p| route.to_local(p[0], p[1])).collect()))
        .collect();
    classify(route, &roads)
}

/// A line with extra points put in so that none are more than `spacing` apart.
pub(super) fn resample(line: &[(f64, f64)], spacing: f64) -> Vec<(f64, f64)> {
    let mut points: Vec<(f64, f64)> = Vec::new();
    for w in line.windows(2) {
        let steps = ((w[1].0 - w[0].0).hypot(w[1].1 - w[0].1) / spacing).ceil().max(1.0) as usize;
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            points.push((w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t));
        }
    }
    points.extend(line.last());
    points
}

/// Answers "is this on, or across, the route?" for pieces of other roads.
struct Beside<'a> {
    route: &'a Route,
    cells: HashMap<(i32, i32), Vec<u32>>,
}

impl<'a> Beside<'a> {
    const CELL: f64 = 15.0;

    fn new(route: &'a Route) -> Self {
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for i in 0..route.n {
            cells.entry(Self::cell(route.x[i], route.z[i])).or_default().push(i as u32);
        }
        Self { route, cells }
    }

    fn cell(x: f64, z: f64) -> (i32, i32) {
        ((x / Self::CELL).floor() as i32, (z / Self::CELL).floor() as i32)
    }

    /// The route sample nearest `p`, if one is within `reach` metres.
    fn nearest(&self, p: (f64, f64), reach: f64) -> Option<usize> {
        self.nearest_in(&self.cells, p, reach)
    }

    fn nearest_in(&self, cells: &HashMap<(i32, i32), Vec<u32>>, p: (f64, f64), reach: f64) -> Option<usize> {
        let (cx, cz) = Self::cell(p.0, p.1);
        let mut best = (reach * reach, None);
        let cells_out = (reach / Self::CELL).ceil() as i32;
        for ix in cx - cells_out..=cx + cells_out {
            for iz in cz - cells_out..=cz + cells_out {
                for &i in cells.get(&(ix, iz)).map_or(&[][..], |v| v) {
                    let d2 = (self.route.x[i as usize] - p.0).powi(2) + (self.route.z[i as usize] - p.1).powi(2);
                    if d2 < best.0 {
                        best = (d2, Some(i as usize));
                    }
                }
            }
        }
        best.1
    }

    /// Whether the piece `a→b` of a mapped road runs along the route within `reach` metres: that is, is the route.
    fn same_road(&self, a: (f64, f64), b: (f64, f64), reach: f64) -> bool {
        self.along(a, b, reach, 0.8)
    }

    /// As `same_road`, with how nearly parallel it must be given as a cosine.
    fn along(&self, a: (f64, f64), b: (f64, f64), reach: f64, cos: f64) -> bool {
        let Some(i) = self.nearest(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), reach) else { return false };
        let r = self.route;
        let (before, after) = (i.saturating_sub(1), (i + 1).min(r.n - 1));
        let (tx, tz) = (r.x[after] - r.x[before], r.z[after] - r.z[before]);
        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
        (tx * dx + tz * dz).abs() >= cos * tx.hypot(tz) * dx.hypot(dz)
    }

    fn within_ridden_line(&self, p: (f64, f64), reach: f64) -> bool {
        let Some(i) = self.nearest(p, (reach + self.route.step).min(Self::CELL)) else { return false };
        let at = |i| (self.route.x[i], self.route.z[i]);
        (i.saturating_sub(1)..(i + 1).min(self.route.n - 1)).any(|j| to_segment(p, at(j), at(j + 1)) < reach)
    }

    /// For each piece of a road (between consecutive `points`): if it is part of a stretch that
    /// keeps close beside the route for some way — and so may be the road the route is on — the
    /// route sample it is beside and its distance from it. A road that merely merges with the
    /// route, or leaves it, is close only briefly.
    fn shadowed(&self, road: &Chain, points: &[(f64, f64)], road_ride: bool) -> Vec<Option<(usize, f64)>> {
        let n = points.len().max(1) - 1;
        if road.kind.is_rail() {
            return vec![None; n];
        }
        let roundabout = road_ride && road.closed && road.oneway;
        let reach = if roundabout {
            SAME_ROAD_M
        } else if road.oneway {
            SAME_ONEWAY_M
        } else if road.kind.is_path() {
            SAME_PATH_M
        } else {
            SAME_ROAD_M
        };
        let mut found: Vec<Option<(usize, f64)>> = (0..n)
            .map(|k| {
                let (a, b) = (points[k], points[k + 1]);
                if roundabout && !(self.within_ridden_line(a, 3.0) && self.within_ridden_line(b, 3.0)) {
                    return None;
                }
                let middle = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                let cosine = if roundabout { 0.8 } else { SAME_COS };
                let i = self.nearest(middle, reach).filter(|_| self.along(a, b, reach, cosine))?;
                Some((i, (self.route.x[i] - middle.0).hypot(self.route.z[i] - middle.1)))
            })
            .collect();
        let length = |k: usize| (points[k + 1].0 - points[k].0).hypot(points[k + 1].1 - points[k].1);
        let mut k = 0;
        while k < n {
            let run = (k..n).take_while(|&j| found[j].is_some()).count();
            let min_run = if roundabout { 0.0 } else { SAME_FOR_M };
            if run > 0 && (k..k + run).map(length).sum::<f64>() < min_run {
                found[k..k + run].fill(None);
            }
            k += run.max(1);
        }
        found
    }

    /// Whether the piece `a→b` (no longer than a cell) cuts across the route.
    fn crosses(&self, a: (f64, f64), b: (f64, f64)) -> bool {
        let r = self.route;
        let (ca, cb) = (Self::cell(a.0, a.1), Self::cell(b.0, b.1));
        (ca.0.min(cb.0) - 1..=ca.0.max(cb.0) + 1).any(|ix| {
            (ca.1.min(cb.1) - 1..=ca.1.max(cb.1) + 1).any(|iz| {
                self.cells
                    .get(&(ix, iz))
                    .is_some_and(|list| list.iter().any(|&i| (i as usize) + 1 < r.n && crossing(a, b, (r.x[i as usize], r.z[i as usize]), (r.x[i as usize + 1], r.z[i as usize + 1])).is_some()))
            })
        })
    }
}

/// The ground's fine roughness is smoothed away under a road and comes back over this distance beyond its edge.
pub(super) const CALM_FROM: f64 = 3.0;
pub(super) const CALM_TO: f64 = 14.0;
/// Ends of mapped ways this close together are the same junction.
const NODE: f64 = 0.4;

fn node(p: (f64, f64)) -> (i64, i64) {
    ((p.0 / NODE).round() as i64, (p.1 / NODE).round() as i64)
}

#[derive(Clone, Copy, Default, PartialEq)]
struct CarriagewayDetail {
    link: bool,
    width: Option<f64>,
    lanes: Option<u8>,
}

struct TaggedRoadPiece<T> {
    edge: [(f64, f64); 2],
    kind: RoadKind,
    detail: T,
}

type DetailIndex<T> = HashMap<(i32, i32), Vec<TaggedRoadPiece<T>>>;

#[derive(Default)]
pub(super) struct NearbyRoadDetails {
    tags: DetailIndex<CarriagewayDetail>,
    appearance: DetailIndex<StreetAppearance>,
    centres: DetailIndex<()>,
    directions: HashMap<(i32, i32), Vec<[(f64, f64); 2]>>,
}

impl NearbyRoadDetails {
    const CELL: f64 = 20.0;
    const REACH: f64 = 3.0;

    fn cell(a: (f64, f64), b: (f64, f64)) -> (i32, i32) {
        (((a.0 + b.0) / (2.0 * Self::CELL)).floor() as i32, ((a.1 + b.1) / (2.0 * Self::CELL)).floor() as i32)
    }

    pub(super) fn new(route: &Route, ways: &[super::MappedWay], roads: &[Road]) -> Self {
        let mut details = Self::default();
        for way in ways {
            let lanes = way.street.and_then(|street| street.adjacent_lanes);
            let Some(kind) = super::mvt::road_kind(&way.highway, false, false) else { continue };
            let mut appearance = way.street.map(|s| s.appearance).unwrap_or_default();
            if matches!(kind, RoadKind::Minor | RoadKind::Main | RoadKind::Major | RoadKind::Service | RoadKind::Track) {
                appearance.road_surface = way.surface;
            }
            let dimensioned = (!kind.is_path() || kind == RoadKind::Footway || appearance.split_width().is_some()) && (way.width.is_some() || lanes.is_some());
            if kind.is_rail() || (!dimensioned && appearance == StreetAppearance::default()) {
                continue;
            }
            let line: Vec<_> = way.line.iter().map(|p| route.to_local(p[0], p[1])).collect();
            for piece in resample(&line, 12.0).windows(2) {
                let a = piece[0];
                let b = piece[1];
                if (b.0 - a.0).hypot(b.1 - a.1) < 0.01 {
                    continue;
                }
                let detail = CarriagewayDetail { width: way.width, lanes, link: way.highway.ends_with("_link") };
                // Keep lighting and materials independent of geometry. A lit-only
                // way must not change resampling, precedence or road widths.
                if dimensioned {
                    details.tags.entry(Self::cell(a, b)).or_default().push(TaggedRoadPiece { edge: [a, b], kind, detail });
                }
                if appearance != StreetAppearance::default() {
                    details.appearance.entry(Self::cell(a, b)).or_default().push(TaggedRoadPiece { edge: [a, b], kind, detail: appearance });
                }
            }
        }
        if !details.tags.is_empty() || !details.appearance.is_empty() {
            for road in roads.iter().filter(|road| !road.kind.is_rail()) {
                let line: Vec<_> = road.line.iter().map(|p| route.to_local(p[0], p[1])).collect();
                for piece in resample(&line, 12.0).windows(2) {
                    let [a, b] = [piece[0], piece[1]];
                    let (x, z) = Self::cell(a, b);
                    if (x - 1..=x + 1).any(|x| (z - 1..=z + 1).any(|z| details.tags.contains_key(&(x, z)) || details.appearance.contains_key(&(x, z)))) {
                        details.centres.entry((x, z)).or_default().push(TaggedRoadPiece { edge: [a, b], kind: road.kind, detail: () });
                    }
                }
            }
        }
        details
    }

    // Retain original travel direction before chains reverse their edges.
    // Tile-only inference is conservative: require a sustained opposite
    // carriageway, excluding close tram medians, short links and roundabouts.
    fn index_directions(&mut self, route: &Route, roads: &[Road]) {
        for road in roads.iter().filter(|r| r.oneway && r.kind.marked()) {
            let line: Vec<_> = road.line.iter().map(|p| route.to_local(p[0], p[1])).collect();
            for w in resample(&line, 12.0).windows(2) {
                self.directions.entry(Self::cell(w[0], w[1])).or_default().push([w[0], w[1]]);
            }
        }
    }

    fn divided_lanes(&self, road: &Chain, points: &[(f64, f64)]) -> Option<u8> {
        if !road.oneway || road.closed || !road.kind.marked() || self.directions.is_empty() {
            return None;
        }
        let mut length = 0.;
        let mut paired = 0.;
        for w in points.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (x, z) = Self::cell(a, b);
            let (dx, dz) = (b.0 - a.0, b.1 - a.1);
            let len = dx.hypot(dz);
            let at = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
            let (mut own, mut opposite) = (0.0, 0.0);
            let mut nearest = 35.0;
            for u in x - 2..=x + 2 {
                for v in z - 2..=z + 2 {
                    for &[p, q] in self.directions.get(&(u, v)).into_iter().flatten() {
                        let (tx, tz) = (q.0 - p.0, q.1 - p.1);
                        let dot = dx * tx + dz * tz;
                        if dot.abs() <= 0.96 * len * tx.hypot(tz) {
                            continue;
                        }
                        let d = to_segment(at, p, q);
                        if d < 1.0 {
                            own = dot.signum();
                        }
                        let lateral = ((p.0 - at.0) * dz - (p.1 - at.1) * dx).abs() / len;
                        if lateral >= 14.0 && d < nearest {
                            nearest = d;
                            opposite = dot.signum();
                        }
                    }
                }
            }
            length += len;
            if own * opposite < 0.0 {
                paired += len;
            }
        }
        (paired >= 70.0 && paired >= length * 0.6).then_some(if road.kind == RoadKind::Major { 3 } else { 2 })
    }

    pub(super) fn is_link(&self, kind: RoadKind, [a, b]: [(f64, f64); 2]) -> bool {
        self.find(kind, a, b).is_some_and(|detail| detail.link)
    }

    pub(super) fn mapped_width(&self, kind: RoadKind, [a, b]: [(f64, f64); 2]) -> Option<f64> {
        self.find(kind, a, b).and_then(|d| d.width)
    }

    fn find(&self, kind: RoadKind, a: (f64, f64), b: (f64, f64)) -> Option<CarriagewayDetail> {
        self.match_piece(&self.tags, kind, a, b).map(|p| p.detail)
    }

    fn appearance(&self, kind: RoadKind, a: (f64, f64), b: (f64, f64)) -> StreetAppearance {
        let Some(p) = self.match_piece(&self.appearance, kind, a, b) else { return StreetAppearance::default() };
        let [u, v] = p.edge;
        if (v.0 - u.0) * (b.0 - a.0) + (v.1 - u.1) * (b.1 - a.1) < 0. {
            p.detail.reversed()
        } else {
            p.detail
        }
    }

    fn match_piece<'a, T: PartialEq>(&self, index: &'a DetailIndex<T>, kind: RoadKind, a: (f64, f64), b: (f64, f64)) -> Option<&'a TaggedRoadPiece<T>> {
        if index.is_empty() {
            return None;
        }
        let (cx, cz) = Self::cell(a, b);
        let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
        fn around<T>(index: &DetailIndex<T>, x: i32, z: i32) -> impl Iterator<Item = &TaggedRoadPiece<T>> {
            (x - 1..=x + 1).flat_map(move |x| (z - 1..=z + 1).flat_map(move |z| index.get(&(x, z)).into_iter().flatten()))
        }
        let eligible = |other: RoadKind, [u, v]: [(f64, f64); 2]| {
            let (ax, az) = (v.0 - u.0, v.1 - u.1);
            let span = ax.hypot(az);
            other == kind && span > 0.01 && (dx * ax + dz * az).abs() >= 0.95 * dx.hypot(dz) * span
        };
        let distance_to = |piece: &TaggedRoadPiece<T>| to_segment(mid, piece.edge[0], piece.edge[1]);
        let candidates = || around(index, cx, cz).filter(|piece| eligible(piece.kind, piece.edge) && distance_to(piece) <= Self::REACH);
        let nearest = candidates().min_by(|a, b| distance_to(a).total_cmp(&distance_to(b)))?;
        let distance = distance_to(nearest);
        let point = nearest_on_segment(mid, nearest.edge[0], nearest.edge[1]);
        let (x, z) = Self::cell(point, point);
        // An untagged parallel carriageway must not borrow a tag closer to another tile centreline.
        let transferred = around(&self.centres, x, z).any(|piece| eligible(piece.kind, piece.edge) && to_segment(point, piece.edge[0], piece.edge[1]) + 0.6 < to_segment(point, a, b));
        let ambiguous = candidates().any(|other| other.detail != nearest.detail && distance_to(other) < distance + 0.6);
        (!transferred && !ambiguous).then_some(nearest)
    }
}

/// A run of mapped ways joined end to end.
struct Chain {
    kind: RoadKind,
    oneway: bool,
    line: Vec<(f64, f64)>,
    /// Comes back to where it started: a roundabout, or a loop of road.
    closed: bool,
}

impl Chain {
    /// The line with points no more than twenty metres apart, and no two in the same place.
    fn points(&self, road_ride: bool) -> Vec<(f64, f64)> {
        let stride = if road_ride && self.closed && self.oneway { 4.0 } else { 20.0 };
        let mut points = resample(&self.line, stride);
        points.dedup_by(|a, b| (a.0 - b.0).hypot(a.1 - b.1) < 1e-6);
        points
    }
}

/// Joins ways that carry on from one another — the map splits a road wherever anything about it
/// changes or another road meets it, and the tiles cut it again at their borders — so that each
/// bend and each stretch of painted line can be drawn in one piece. At a junction the road that
/// goes most nearly straight on is the one that continues; a roundabout comes out as one ring.
/// Also returns the ends that are left at junctions, where a corner will want filling.
fn chains(ways: Vec<(RoadKind, bool, Vec<(f64, f64)>)>, junction_nodes: &HashSet<(i64, i64)>) -> (Vec<Chain>, Vec<((f64, f64), RoadKind)>) {
    type End = (usize, bool);
    let tip = |(w, tail): End| if tail { ways[w].2[ways[w].2.len() - 1] } else { ways[w].2[0] };
    // Unit direction in which the way leaves its end.
    let leaving = |(w, tail): End| {
        let line = &ways[w].2;
        let (a, b) = if tail { (line[line.len() - 1], line[line.len() - 2]) } else { (line[0], line[1]) };
        let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
        ((b.0 - a.0) / len, (b.1 - a.1) / len)
    };
    let mut ends: HashMap<(i64, i64), Vec<End>> = HashMap::new();
    for w in 0..ways.len() {
        for end in [(w, false), (w, true)] {
            ends.entry(node(tip(end))).or_default().push(end);
        }
    }
    // Pair off the ends at each junction, straightest first.
    let mut onward: HashMap<End, End> = HashMap::new();
    let mut loose = Vec::new();
    for at in ends.values() {
        let mut pairs: Vec<(f64, End, End)> = Vec::new();
        for (k, &a) in at.iter().enumerate() {
            for &b in &at[k + 1..] {
                let (u, v) = (leaving(a), leaving(b));
                let turn = u.0 * v.0 + u.1 * v.1;
                // Two ends alone carry on whatever the angle; among more, only one that goes roughly straight on.
                if ways[a.0].0 == ways[b.0].0 && ways[a.0].1 == ways[b.0].1 && (at.len() == 2 || turn < -0.75) {
                    pairs.push((turn, a, b));
                }
            }
        }
        pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
        for (_, a, b) in pairs {
            if !onward.contains_key(&a) && !onward.contains_key(&b) {
                onward.insert(a, b);
                onward.insert(b, a);
            }
        }
        if at.len() >= 2 {
            loose.extend(at.iter().filter(|e| !onward.contains_key(e)).map(|&e| (tip(e), ways[e.0].0)));
        }
    }
    let mut used = vec![false; ways.len()];
    let mut out = Vec::new();
    for start in 0..ways.len() {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut line = ways[start].2.clone();
        let mut closed = false;
        // Grow from the tail, then turn round and grow from what was the head.
        for pass in 0..2 {
            let mut end: End = (start, pass == 0);
            while let Some(&(next, next_tail)) = onward.get(&end) {
                if next == start {
                    closed = true;
                    break;
                }
                if used[next] {
                    break;
                }
                used[next] = true;
                let mut more = ways[next].2.clone();
                if next_tail {
                    more.reverse();
                }
                line.extend(more.into_iter().skip(1));
                end = (next, !next_tail);
            }
            if closed {
                break;
            }
            line.reverse();
        }
        let length: f64 = line.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
        // A small ring is a roundabout, whatever the map says about which way traffic goes round it.
        let oneway = ways[start].1 || (closed && length < ROUNDABOUT_M);
        out.push(Chain { kind: ways[start].0, oneway, line: rounded(&line, closed, junction_nodes), closed });
    }
    (out, loose)
}

/// Rounds the corners of a mapped line a little (two rounds of corner-cutting, never taking more
/// than a few metres off a corner), so that a bend drawn with a handful of points becomes a curve.
fn rounded(line: &[(f64, f64)], closed: bool, junction_nodes: &HashSet<(i64, i64)>) -> Vec<(f64, f64)> {
    let mut line = line.to_vec();
    for _ in 0..2 {
        let n = line.len();
        if n < 3 {
            break;
        }
        let mut out = Vec::with_capacity(n * 2);
        for i in 0..n {
            let (before, after) = if closed { (Some(if i == 0 { n - 2 } else { i - 1 }), Some(if i + 1 == n { 1 } else { i + 1 })) } else { (i.checked_sub(1), (i + 1 < n).then_some(i + 1)) };
            let (Some(a), Some(c)) = (before, after) else {
                out.push(line[i]);
                continue;
            };
            let (p, q, r) = (line[a], line[i], line[c]);
            let (la, lc) = ((p.0 - q.0).hypot(p.1 - q.1), (r.0 - q.0).hypot(r.1 - q.1));
            let straight = ((q.0 - p.0) * (r.0 - q.0) + (q.1 - p.1) * (r.1 - q.1)) / (la * lc).max(1e-9);
            // Leave alone what is already straight, and corners that are meant: a turn at a junction.
            if junction_nodes.contains(&node(q)) || !(0.3..0.996).contains(&straight) || la < 0.5 || lc < 0.5 {
                out.push(q);
                continue;
            }
            let (ta, tc) = ((CORNER_M / la).min(0.25), (CORNER_M / lc).min(0.25));
            out.push((q.0 + (p.0 - q.0) * ta, q.1 + (p.1 - q.1) * ta));
            out.push((q.0 + (r.0 - q.0) * tc, q.1 + (r.1 - q.1) * tc));
        }
        // A ring still starts and ends at one point.
        if closed {
            let n = out.len();
            out[n - 1] = out[0];
        }
        line = out;
    }
    line
}

/// A mapped road that stays this close to the route (footways get less room — a cycle path really
/// does run alongside the carriageway — and one-way roads least: one close beside the route is
/// the other carriageway), this nearly parallel (as a cosine), for this far, is the road the
/// route is on. The distance allows for a recorded track that wanders.
const SAME_ROAD_M: f64 = 6.0;
const SAME_PATH_M: f64 = 3.5;
const SAME_ONEWAY_M: f64 = 2.5;
const SAME_COS: f64 = 0.94;
const SAME_FOR_M: f64 = 40.0;
/// Where the map is loaded but no road runs along the route for at least this far, the rider
/// is off the mapped network: a field, a beach, a trail nobody has mapped. Shorter gaps are
/// junctions and GPS wander, and keep the road either side.
const OFF_MAP_M: f64 = 100.0;
/// The dirt track drawn off the mapped network (a trail, but wide enough for a farm vehicle).
const OFF_MAP_WIDTH: f64 = 3.0;
/// A ring of road no longer than this is a roundabout.
const ROUNDABOUT_M: f64 = 450.0;
const CORNER_M: f64 = 4.0;
/// Gauge of a railway, and the width its rails are drawn (generously, so they show).
pub(super) const GAUGE: f64 = 1.435;
pub(super) const RAIL_HEAD: f64 = 0.16;
/// Width of the line painted along each edge of a main road.
const EDGE_LINE: f64 = 0.18;

/// What the route's road is like at every route sample.
struct RouteRoad {
    surfaces: Vec<super::surface::Surface>,
    widths: Vec<f64>,
    marked: Vec<bool>,
    cycle_lanes: Vec<[Option<f64>; 2]>,
    appearance: Vec<super::surface::StreetAppearance>,
    sidewalks: Vec<[Option<super::Sidewalk>; 2]>,
    placement_lanes: Vec<Option<u8>>,
    paint_lanes: Vec<Option<u8>>,
    trails: Vec<Option<super::surface::Trail>>,
}

/// The surface and width at every route sample, and where it is a trail: from the tags of the
/// mapped way the route follows where the map has them, otherwise guessed from what kind of road it is.
fn route_road(route: &Route, beside: &Beside, kinds: &[Option<RoadKind>], mapped: &[super::surface::MappedWay], covered: &[bool], road_ride: bool) -> RouteRoad {
    use super::surface::{highway_marked, highway_width, is_trail, smooth_widths, tidy, Surface, Trail, MAX_WIDTH, MIN_RUN_M, MIN_WIDTH, TRAIL_MIN_WIDTH, TRAIL_WIDTH};
    // Main roads have a centre line; lanes, streets, tracks and paths don't. Off the map: as a main road.
    let mut marked: Vec<bool> = kinds.iter().map(|k| k.is_none_or(|k| matches!(k, RoadKind::Main | RoadKind::Major))).collect();
    let mut surfaces: Vec<Surface> = kinds
        .iter()
        .map(|k| match k {
            Some(RoadKind::Track) => Surface::Gravel,
            Some(RoadKind::Path) => Surface::Dirt,
            _ => Surface::Asphalt,
        })
        .collect();
    let mut widths: Vec<f64> = kinds
        .iter()
        .map(|k| match k {
            Some(kind @ (RoadKind::Main | RoadKind::Major)) if road_ride => kind.width(),
            Some(RoadKind::Major) => 7.5,
            Some(RoadKind::Main) => 6.8,
            Some(RoadKind::Minor) => 5.5,
            Some(RoadKind::Pedestrian) => 4.5,
            Some(RoadKind::Service) => 3.5,
            Some(RoadKind::Track) => 3.0,
            Some(kind @ (RoadKind::Cycleway | RoadKind::Steps)) => kind.width(),
            Some(RoadKind::Footway) => 2.5,
            Some(RoadKind::Path) => TRAIL_WIDTH,
            // Nothing mapped alongside: a recorded track off the map, or no map at all.
            _ => super::ROAD_WIDTH,
        })
        .collect();
    // The tiles don't say whether a path is paved; the tags below do, where they can be had.
    let mut trails: Vec<Option<Trail>> = kinds.iter().map(|k| matches!(k, Some(RoadKind::Path)).then(Trail::default)).collect();
    // Mapped tags, on the stretches of road that run along the route (not ones crossing it).
    let mut cycle_lanes = vec![[None; 2]; route.n];
    let mut appearance = vec![super::surface::StreetAppearance::default(); route.n];
    let mut sidewalks = vec![[None; 2]; route.n];
    let mut placement_lanes = vec![None; route.n];
    let mut paint_lanes = vec![None; route.n];
    let mut explicit_markings = vec![None; route.n];
    let mut link = vec![false; route.n];
    let mut path_width: Vec<bool> = kinds.iter().map(|kind| kind.is_some_and(|k| k.is_path() || k == RoadKind::Track)).collect();
    // Distinguish an unmapped paved frontage from a trail. Nearby evidence
    // affects only the surface of an existing gap, never its alignment.
    let mut arterial = vec![false; route.n];
    let mut approach = vec![None; route.n];
    let mut best = vec![f64::INFINITY; route.n];
    for (id, way) in mapped.iter().enumerate() {
        let trail = is_trail(&way.highway, way.surface, way.mtb, way.hiking).then(|| match way.mtb {
            Some(g) => Trail { grade: Some(g), estimated: false },
            None => Trail { grade: way.hiking, estimated: way.hiking.is_some() },
        });
        let width = way.width.or_else(|| if trail.is_some() { Some(TRAIL_WIDTH) } else { highway_width(&way.highway) });
        // Fine enough that every route sample beside the way is the nearest to some piece of it.
        let line = resample(&way.line.iter().map(|p| route.to_local(p[0], p[1])).collect::<Vec<_>>(), (route.step / 2.0).min(4.0));
        let paved = road_ride && matches!(way.surface, Some(Surface::Asphalt | Surface::Concrete | Surface::Cobbles));
        let wide = paved && matches!(way.highway.as_str(), "primary" | "secondary" | "tertiary") && width.is_some_and(|w| w >= 10.);
        let access = paved && matches!(way.highway.as_str(), "service" | "footway" | "pedestrian" | "cycleway");
        for w in line.windows(2) {
            let mid = ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0);
            if wide && beside.along(w[0], w[1], 15., 0.88) {
                if let Some(i) = beside.nearest(mid, 15.) {
                    arterial[i] = true;
                }
            } else if access {
                if let Some(i) = beside.nearest(mid, 4.) {
                    approach[i] = Some(id);
                }
            }
            if !beside.along(w[0], w[1], SAME_ROAD_M, SAME_COS) {
                continue;
            }
            let Some(i) = beside.nearest(mid, SAME_ROAD_M) else { continue };
            let at = (route.x[i], route.z[i]);
            let nearest = nearest_on_segment(at, w[0], w[1]);
            let d = (at.0 - nearest.0).hypot(at.1 - nearest.1);
            let score = d + way.bicycle.map_or(0.0, super::surface::BicycleAccess::match_penalty);
            if score < best[i] {
                best[i] = score;
                match (way.surface, trail) {
                    (Some(s), _) => surfaces[i] = s,
                    // An untagged trail is earth.
                    (None, Some(_)) => surfaces[i] = Surface::Dirt,
                    (None, None) => {}
                }
                if let Some(w) = width {
                    widths[i] = w;
                }
                let street = way.street.filter(|_| road_ride && trail.is_none());
                // One divider separates two mapped lanes even if both carry traffic in the same direction.
                // An explicit no-markings tag is represented as one paint lane and keeps its unmarked surface.
                paint_lanes[i] = street.and_then(|s| s.adjacent_lanes);
                explicit_markings[i] = street.and_then(|s| match s.adjacent_lanes {
                    Some(1) => Some(false),
                    Some(2) if !s.two_way_two_lane => Some(true),
                    _ => s.markings,
                });
                marked[i] = highway_marked(&way.highway);
                trails[i] = trail;
                link[i] = way.highway.ends_with("_link");
                path_width[i] = trail.is_some() || matches!(way.highway.as_str(), "cycleway" | "footway" | "path" | "bridleway" | "track" | "steps");
                appearance[i] = way.street.filter(|_| road_ride).map(|s| s.appearance).unwrap_or_default();
                let mut lanes = way.cycle_lanes.unwrap_or([None; 2]);
                // A GPS line already riding near the edge must not receive another lane shift.
                let centred = d <= (widths[i] * 0.18).min(1.2);
                let mut walks = street.filter(|_| centred).map_or([None; 2], |s| s.sidewalks);
                placement_lanes[i] = street.filter(|_| centred && !matches!(way.bicycle, Some(super::BicycleAccess::Prohibited | super::BicycleAccess::UseSidepath))).and_then(|s| {
                    // On a confirmed divided artery the rider belongs in the
                    // outer lane, also through a bridge. A measured offset wins.
                    s.placement_lanes().or_else(|| s.adjacent_lanes.filter(|&n| n >= 3 && s.markings == Some(false) && !link[i] && kinds[i].is_some_and(RoadKind::marked)))
                });
                let (a, b) = (i.saturating_sub(1), (i + 1).min(route.n - 1));
                if (route.x[b] - route.x[a]) * (w[1].0 - w[0].0) + (route.z[b] - route.z[a]) * (w[1].1 - w[0].1) < 0.0 {
                    lanes.swap(0, 1);
                    walks.swap(0, 1);
                    appearance[i] = appearance[i].reversed();
                }
                cycle_lanes[i] = lanes;
                sidewalks[i] = walks;
            }
        }
    }
    // A long gap usually indicates a dirt track. Keep a narrow paved surface
    // only with sustained arterial and independent access evidence.
    let off_map: Vec<bool> = (0..route.n).map(|i| covered[i] && kinds[i].is_none() && best[i].is_infinite()).collect();
    for (from, to, missing) in super::surface::runs(&off_map) {
        let length = (to - from) as f64 * route.step;
        if !missing || from == 0 || to == route.n || length > 30.0 {
            continue;
        }
        let before = from - 1;
        if trails[before].is_some() || trails[to].is_some() || surfaces[before] != surfaces[to] || (widths[before] - widths[to]).abs() > 0.75 {
            continue;
        }
        let (surface, width, centre_line) = (surfaces[before], widths[before], marked[before]);
        surfaces[from..to].fill(surface);
        widths[from..to].fill(width);
        marked[from..to].fill(centre_line);
    }
    for (from, to, off) in super::surface::runs(&off_map) {
        if off && (to - from) as f64 * route.step >= OFF_MAP_M {
            let mut accesses = approach[from..to].iter().flatten();
            let frontage = (to - from) as f64 * route.step <= 200.
                && arterial[from..to].iter().filter(|&&near| near).count() * 5 >= (to - from) * 3
                && accesses.next().is_some_and(|first| accesses.any(|next| next != first));
            if frontage {
                surfaces[from..to].fill(Surface::Asphalt);
                trails[from..to].fill(None);
            } else {
                surfaces[from..to].fill(Surface::Dirt);
                trails[from..to].fill(Some(Trail::default()));
            }
            widths[from..to].fill(OFF_MAP_WIDTH);
            marked[from..to].fill(false);
            path_width[from..to].fill(true);
        }
    }
    let min_run = (MIN_RUN_M / route.step).ceil() as usize;
    tidy(&mut surfaces, min_run);
    // A trail for less than a short stretch (a path's end at a junction) is mapping noise too.
    tidy(&mut trails, min_run);
    for (i, (w, trail)) in widths.iter_mut().zip(&trails).enumerate() {
        let minimum = if trail.is_some() || kinds[i].is_some_and(RoadKind::is_path) { TRAIL_MIN_WIDTH } else { MIN_WIDTH };
        let maximum = if road_ride && !path_width[i] { super::surface::MAX_CARRIAGEWAY_WIDTH } else { MAX_WIDTH };
        *w = w.clamp(minimum, maximum);
    }
    let width_window = ((40.0 / route.step).round() as usize) | 1;
    if road_ride {
        // A path is a separate facility. A junction can change width without narrowing the street on approach.
        let sections: Vec<_> = path_width.into_iter().zip(link).collect();
        for (from, to, _) in super::surface::runs(&sections) {
            smooth_widths(&mut widths[from..to], width_window);
        }
    } else {
        smooth_widths(&mut widths, width_window);
    }
    // Like surfaces, a change of markings for less than a short stretch is mapping noise.
    tidy(&mut marked, min_run);
    for (marked, explicit) in marked.iter_mut().zip(explicit_markings) {
        if let Some(value) = explicit {
            *marked = value;
        }
    }
    RouteRoad { surfaces, widths, marked, cycle_lanes, appearance, sidewalks, placement_lanes, paint_lanes, trails }
}

impl Scene {
    pub fn new(route: &Route, scenery: &Scenery) -> Self {
        Self::for_course(route, scenery, false)
    }

    pub(super) fn for_course(route: &Route, scenery: &Scenery, road_ride: bool) -> Self {
        let local = |line: &[[f64; 2]]| line.iter().map(|p| route.to_local(p[0], p[1])).collect::<Vec<_>>();
        let mut scene = Scene { road_ride, tiles: scenery.tiles.iter().map(|t| (t[0], t[1])).collect(), ..Default::default() };

        if road_ride {
            scene.stairs = super::stairs::Stairs::new(route, &scenery.ways);
            scene.road_marks = super::roads::RoadMarks::new(route, scenery);
            scene.marked_crossings = scenery.ways.iter().filter(|way| way.street.is_some_and(|s| s.marked_crossing)).map(|way| local(&way.line)).collect();
        }
        for area in &scenery.areas {
            let rings: Vec<Vec<(f64, f64)>> = area.rings.iter().map(|r| local(r)).collect();
            match area.kind {
                AreaKind::Forest => {
                    scene.forest.fill(&rings);
                    scene.counts.forests += 1;
                }
                AreaKind::Residential => scene.residential.fill(&rings),
                AreaKind::Industrial | AreaKind::Farmyard => scene.industrial.fill(&rings),
                AreaKind::Allotments => scene.allotments.fill(&rings),
                AreaKind::Park => scene.park.fill(&rings),
                AreaKind::Grass => scene.grass.fill(&rings),
                AreaKind::Water => {
                    scene.water.fill(&rings);
                    scene.counts.waters += 1;
                }
            }
        }

        for way in &scenery.waterways {
            let half = match way.kind {
                WaterwayKind::River => 5.0,
                WaterwayKind::Canal => 3.5,
                WaterwayKind::Stream => 1.3,
            };
            scene.add_waterway(&local(&way.line), half);
            scene.counts.waters += 1;
        }

        // Roads only: a cyclist is never on the railway that happens to run alongside.
        let (structures, structure_roads) = classified_structures(route, scenery);
        scene.kinds = structures;

        // Short tunnels become open road passing under a slab, with banks either side.
        for (kind, from, to) in runs(&scene.kinds.clone()) {
            if kind != TUNNEL {
                continue;
            }
            let span = (to - from) as f64 * route.step;
            scene.covered.push([from as f64 * route.step, to as f64 * route.step]);
            if span >= SHORT_TUNNEL_M {
                continue;
            }
            scene.kinds[from..=to].fill(OPEN);
            let mid = (from + to) / 2;
            let (before, after) = (mid.saturating_sub(1), (mid + 1).min(route.n - 1));
            let (tx, tz) = (route.x[after] - route.x[before], route.z[after] - route.z[before]);
            let len = tx.hypot(tz).max(1e-9);
            let (rx, rz) = (tz / len * 9.0, -tx / len * 9.0);
            let top = route.ele[from..=to].iter().cloned().fold(f32::MIN, f32::max) as f64;
            scene.overbridges.push(Overbridge { line: vec![(route.x[mid] - rx, route.z[mid] - rz), (route.x[mid] + rx, route.z[mid] + rz)], width: span.max(8.0), deck: top + HEADROOM, rail: false });
        }

        let spare = scene.add_overbridges(route, scenery.crossings.iter().filter(|c| !c.tunnel && c.line.len() >= 2).map(|c| (c.clone(), local(&c.line))).collect());

        // The rest of the road network. The route's own road is in the map too, and is left out.
        let beside = Beside::new(route);
        let ways: Vec<_> = scenery.roads.iter().filter(|r| r.line.len() >= 2).map(|r| (r.kind, r.oneway, local(&r.line))).collect();
        if road_ride {
            // Chaining can put an intersection in the interior of both resulting lines.
            let mut nodes = HashMap::new();
            for (index, (kind, _, line)) in ways.iter().enumerate() {
                if super::pavement::profile_kind(*kind) {
                    for &point in line {
                        let (first, shared, _) = nodes.entry(node(point)).or_insert((index, false, point));
                        *shared |= *first != index;
                    }
                }
            }
            scene.profile_junctions = nodes.into_values().filter_map(|(_, shared, point)| shared.then_some(point)).collect();
            scene.profile_junctions.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        }
        let junction_nodes = scene.profile_junctions.iter().copied().map(node).collect();
        let (roads, loose) = chains(ways, &junction_nodes);
        scene.counts.roads = roads.len();
        let mut nearby = if road_ride { NearbyRoadDetails::new(route, &scenery.ways, &scenery.roads) } else { NearbyRoadDetails::default() };
        if road_ride {
            nearby.index_directions(route, &scenery.roads);
        }
        let lines: Vec<_> = roads
            .iter()
            .map(|road| {
                let points = road.points(road_ride);
                if road_ride && matches!(road.kind, RoadKind::Footway | RoadKind::Cycleway) && points.iter().any(|&p| beside.nearest(p, Beside::CELL).is_some()) {
                    resample(&points, 4.0)
                } else if points.windows(2).any(|p| nearby.find(road.kind, p[0], p[1]).is_some()) {
                    resample(&points, 8.0)
                } else {
                    points
                }
            })
            .collect();
        // Of the mapped roads that run close beside the route, only the nearest at each place is the route's own.
        let mut nearest_road = vec![f64::INFINITY; route.n];
        // … and what kind of road that is, for guessing its surface where it isn't mapped.
        let mut nearest_kind: Vec<Option<RoadKind>> = vec![None; route.n];
        let mut roundabout = vec![false; route.n];
        for (road, points) in roads.iter().zip(&lines) {
            for (i, d) in beside.shadowed(road, points, road_ride).into_iter().flatten() {
                let range = i.saturating_sub(3)..(i + 4).min(route.n);
                for j in range {
                    if d < nearest_road[j] {
                        nearest_road[j] = d;
                        nearest_kind[j] = Some(road.kind);
                        roundabout[j] = road_ride && road.closed && road.oneway;
                    }
                }
            }
        }
        // A matched structure is the road across the water. It does not appear in the ground-road layer.
        for (ground, structure) in nearest_kind.iter_mut().zip(structure_roads) {
            *ground = ground.or(structure);
        }
        let covered: Vec<bool> = (0..route.n).map(|i| scene.covers(route, route.x[i], route.z[i])).collect();
        let mut road = route_road(route, &beside, &nearest_kind, &scenery.ways, &covered, road_ride);
        for (i, roundabout) in roundabout.into_iter().enumerate() {
            if roundabout {
                road.marked[i] = false;
                road.placement_lanes[i] = None;
                road.paint_lanes[i] = None;
            }
        }
        // An untagged arterial bridge uses the two-lane fallback texture.
        // Carry the riding side across its centre stripe, including the join.
        if road_ride {
            for (kind, from, to) in runs(&scene.kinds) {
                if kind != BRIDGE {
                    continue;
                }
                let fade = (12.0 / route.step).ceil() as usize;
                for i in from.saturating_sub(fade)..=(to + fade).min(route.n - 1) {
                    if nearest_kind[i].is_some_and(RoadKind::marked) && road.marked[i] && road.paint_lanes[i].is_none() && road.widths[i] >= 6.0 {
                        road.placement_lanes[i].get_or_insert(2);
                    }
                }
            }
        }
        let eligible: Vec<_> = (0..route.n)
            .map(|i| road.placement_lanes[i].is_some() && (scene.kinds[i] == OPEN || (scene.kinds[i] == BRIDGE && nearest_kind[i].is_some_and(RoadKind::marked))) && road.trails[i].is_none())
            .collect();
        scene.rider_offsets = vec![0.0; route.n];
        for (from, to, on) in super::surface::runs(&eligible) {
            if !on {
                continue;
            }
            for i in from..to {
                let entry = if from == 0 { 1.0 } else { (i - from) as f64 * route.step / 12.0 };
                let exit = if to == route.n { 1.0 } else { (to - i - 1) as f64 * route.step / 12.0 };
                if let Some(lanes) = road.placement_lanes[i] {
                    let half_lane = road.widths[i] / (2.0 * f64::from(lanes));
                    // Road Ride transitions are fitted in world space after the street
                    // footprints are available. Fading here would pull the rider to
                    // the axis twice, even across a single untagged interval.
                    let weight = if road_ride { 1. } else { entry.min(exit).min(1.0) };
                    scene.rider_offsets[i] = (road.widths[i] * 0.5 - half_lane) * weight;
                }
            }
        }
        // Surface textures have just one centre dash. Exposed wider
        // sections receive their dividers from the structures mesh.
        for (i, lanes) in road.paint_lanes.iter().enumerate() {
            if lanes.is_some_and(|count| count >= 3) {
                road.marked[i] = false;
            }
        }
        scene.paint_lanes = road.paint_lanes;
        scene.sidewalks = road.sidewalks;
        (scene.surfaces, scene.widths, scene.marked, scene.trails) = (road.surfaces, road.widths, road.marked, road.trails);
        scene.cycle_lanes = road.cycle_lanes;
        scene.appearance = road.appearance;
        scene.banks = super::berms::banks(route, &scene.trails, &scene.widths, &scene.kinds);
        let streams: Vec<Vec<(f64, f64)>> = scenery.waterways.iter().filter(|w| w.kind == WaterwayKind::Stream).map(|w| local(&w.line)).collect();
        let mapped_fords: Vec<_> = scenery.mapped_fords.iter().filter_map(|p| beside.nearest(route.to_local(p[0], p[1]), SAME_PATH_M)).collect();
        scene.fords = super::fords::fords(route, &streams, &mapped_fords, &scene.trails, &scene.kinds);
        scene.counts.fords = scene.fords.len();
        for (road, points) in roads.iter().zip(&lines) {
            scene.add_road(&beside, road, points, &nearest_road, &nearby);
        }
        // Where several ways meet, each ends square at the junction; a round patch fills the corners between them.
        let mut capped: HashSet<((i64, i64), RoadKind)> = HashSet::new();
        for (tip, kind) in loose {
            if !kind.is_rail() && capped.insert((node(tip), kind)) {
                let mut appearance = StreetAppearance::default();
                if road_ride && !kind.is_path() {
                    // Carry an unambiguous surface over the junction tip.
                    let mut strips = scene
                        .roads_in((tip.0 / CHUNK).floor() as i32, (tip.1 / CHUNK).floor() as i32)
                        .filter(|s| s.kind == kind && !s.cap && (s.a == tip || s.b == tip))
                        .filter_map(|s| s.appearance.road_surface);
                    if let Some(first) = strips.next() {
                        if strips.all(|s| s == first) {
                            appearance.road_surface = Some(first);
                        }
                    }
                }
                scene.add_cap(&beside, tip, kind, kind.width() / 2.0, kind.marked(), appearance);
            }
        }
        // Parallel carriageways, tram tracks and sidewalks can all be inside a
        // single bridge's width. Only the closest non-rail way supplies the ride.
        let mut spans = vec![None; route.n];
        if road_ride {
            for (kind, from, to) in runs(&scene.kinds) {
                if kind == BRIDGE {
                    spans[from..=to].fill(Some((from, to)));
                }
            }
        }
        let mut ridden = HashMap::new();
        for (bridge, line) in spare {
            let line = resample(&line, 6.0);
            let Some(middle) = line.windows(2).nth((line.len() - 1) / 2) else { continue };
            let mid = ((middle[0].0 + middle[1].0) / 2.0, (middle[0].1 + middle[1].1) / 2.0);
            let shared_span = beside.nearest(mid, 20.0).and_then(|i| spans[i]).filter(|_| beside.along(middle[0], middle[1], 20.0, MATCH_COS));
            if let Some((from, to)) = shared_span {
                let i = (from + to) / 2;
                let distance = line.windows(2).map(|w| to_segment((route.x[i], route.z[i]), w[0], w[1])).fold(f64::INFINITY, f64::min);
                if !bridge.kind.is_rail() && distance < MATCH_M && ridden.get(&from).is_none_or(|&(d, _)| distance < d) {
                    ridden.insert(from, (distance, scene.decks.len()));
                }
            } else {
                let on_route = line.windows(2).any(|w| beside.same_road(w[0], w[1], 14.0) || beside.crosses(w[0], w[1]));
                let by_structure = line.iter().any(|&p| beside.nearest(p, 14.0).is_some_and(|i| scene.kinds[i] != OPEN));
                if on_route || by_structure {
                    continue;
                }
            }
            let detail = nearby.find(bridge.kind, middle[0], middle[1]).unwrap_or_default();
            let width = detail.width.unwrap_or_else(|| bridge.kind.width());
            scene.decks.push(Deck { line, kind: bridge.kind, width, lanes: detail.lanes, shared_span, platform: None });
        }
        let mut replaced: Vec<_> = ridden.into_values().map(|(_, index)| index).collect();
        if road_ride {
            scene.assemble_platforms(route, scenery, &replaced);
        }
        replaced.sort_unstable();
        for index in replaced.into_iter().rev() {
            scene.decks.swap_remove(index);
        }
        scene.counts.road_bridges = scene.decks.len();
        scene.route_cells = beside.cells;
        // Painting order within each chunk: lesser ways first, rails last, and each sort's corner patches under its lengths of road.
        let strips = &scene.road_strips;
        for list in scene.road_index.values_mut() {
            // At a fork the through carriageway repaints the overlap last,
            // so the exit cannot punch out its continuous lane dividers.
            list.sort_by_key(|&k| {
                let s = &strips[k as usize];
                (s.layer(), s.lanes.unwrap_or(0))
            });
        }

        for (kind, _, _) in runs(&scene.kinds) {
            match kind {
                BRIDGE => scene.counts.bridges += 1,
                TUNNEL => scene.counts.tunnels += 1,
                _ => {}
            }
        }
        scene.counts.overbridges = scene.overbridges.len();

        for b in &scenery.boundaries {
            for gate in b.detail.gates.iter().flatten() {
                let (x, z) = route.to_local(gate.at[0], gate.at[1]);
                let key = ((x / BOUNDARY_CELL).floor() as i32, (z / BOUNDARY_CELL).floor() as i32);
                let entrances = scene.gates.entry(key).or_default();
                if !entrances.contains(&(x, z, gate.half)) {
                    entrances.push((x, z, gate.half));
                }
            }
            let line = resample(&local(&b.line), super::fields::PIECE);
            for w in line.windows(2) {
                let middle = ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0);
                scene.boundary_cells.insert(((middle.0 / BOUNDARY_CELL).floor() as i32, (middle.1 / BOUNDARY_CELL).floor() as i32));
            }
            let chunk_of = |p: (f64, f64), q: (f64, f64)| (((p.0 + q.0) / 2.0 / super::CHUNK).floor() as i32, ((p.1 + q.1) / 2.0 / super::CHUNK).floor() as i32);
            let mut keys: Vec<(i32, i32)> = line.windows(2).map(|w| chunk_of(w[0], w[1])).collect();
            keys.sort_unstable();
            keys.dedup();
            for key in keys {
                for points in super::fields::runs(&line, |p, q| chunk_of(p, q) == key) {
                    scene.boundaries.entry(key).or_default().push(super::fields::Run { kind: b.kind, detail: b.detail.clipped(&line, &points), points });
                }
            }
        }
        scene.counts.boundaries = scenery.boundaries.len();
        if road_ride {
            scene.paving = super::paving::PavingMap::new(route, &scene, &scenery.paving);
        }
        scene.objects = super::objects::Objects::prepare(&scene, route, &scenery.objects);
        scene
    }

    fn add_waterway(&mut self, line: &[(f64, f64)], half: f64) {
        // Resample finely enough that the ribbon follows the terrain mesh under it.
        let points = resample(line, 2.5);
        if points.len() < 2 {
            return;
        }
        let side = |i: usize| {
            let (a, b) = (points[i.saturating_sub(1)], points[(i + 1).min(points.len() - 1)]);
            let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
            ((b.1 - a.1) / len, -(b.0 - a.0) / len)
        };
        for i in 0..points.len() - 1 {
            let (a, b) = (points[i], points[i + 1]);
            let key = (((a.0 + b.0) / 2.0 / CHUNK).floor() as i32, ((a.1 + b.1) / 2.0 / CHUNK).floor() as i32);
            self.strips.entry(key).or_default().push(Strip { a, b, na: side(i), nb: side(i + 1), half });
        }
    }

    pub(super) fn at_tram_merge(&self, at: (f64, f64)) -> bool {
        self.platforms.iter().any(|p| {
            !p.approaches.is_empty()
                && to_segment(at, p.axis[0], p.axis[1]) <= p.reach + 32.0
                && p.approaches.iter().any(|q| super::pavement::contains(q, at) || to_segment(at, q[0], q[3]) < 1.0 || to_segment(at, q[1], q[2]) < 1.0)
        })
    }

    pub(super) fn common_deck(&self, sample: usize) -> bool {
        self.platforms.iter().any(|p| p.ridden.is_some_and(|(from, to)| (from..=to).contains(&sample)))
    }

    /// Trace the two road edges bounding embedded tram tracks from the
    /// abutment to their junction. A divided corridor that keeps going has
    /// only a short taper at the bridge, leaving its median clear.
    fn tram_approaches(&self, members: &[usize], axis: [(f64, f64); 2]) -> Vec<[(f64, f64); 4]> {
        type Point = (f64, f64);
        let distance = |a: Point, b: Point| (a.0 - b.0).hypot(a.1 - b.1);
        let mut result = Vec::new();
        let length = distance(axis[0], axis[1]);
        if length < 1.0 {
            return result;
        }
        for (start, end) in [(axis[0], axis[1]), (axis[1], axis[0])] {
            let out = ((start.0 - end.0) / length, (start.1 - end.1) / length);
            let across = |p: Point| (p.0 - start.0) * out.1 - (p.1 - start.1) * out.0;
            let station = |p: Point| (p.0 - start.0) * out.0 + (p.1 - start.1) * out.1;
            let mut roads = Vec::new();
            let mut trams = Vec::new();
            for &i in members {
                let deck = &self.decks[i];
                let p = [deck.line[0], *deck.line.last().unwrap()].into_iter().max_by(|a, b| station(*a).total_cmp(&station(*b))).unwrap();
                match deck.kind {
                    RoadKind::Tram => trams.push(across(p)),
                    RoadKind::Main | RoadKind::Major | RoadKind::Minor => roads.push(p),
                    _ => {}
                }
            }
            roads.sort_by(|a, b| across(*a).total_cmp(&across(*b)));
            for pair in roads.windows(2) {
                let width = across(pair[1]) - across(pair[0]);
                if width > 24.0 || !trams.iter().any(|&x| x > across(pair[0]) && x < across(pair[1])) {
                    continue;
                }
                let trace = |tip: Point| {
                    let mut line = vec![tip];
                    let mut p = tip;
                    while station(p) < 30.0 {
                        let chunk = |x: f64| (x / CHUNK).floor() as i32;
                        let next = self
                            .roads_in(chunk(p.0), chunk(p.1))
                            .filter(|s| !s.cap && !s.casing && matches!(s.kind, RoadKind::Main | RoadKind::Major | RoadKind::Minor))
                            .filter_map(|s| {
                                let q = if distance(p, s.a) < 0.6 {
                                    s.b
                                } else if distance(p, s.b) < 0.6 {
                                    s.a
                                } else {
                                    return None;
                                };
                                let advance = station(q) - station(p);
                                let alignment = advance / distance(p, q).max(1e-6);
                                (advance > 0.1 && alignment > 0.5).then_some((alignment, q))
                            })
                            .max_by(|a, b| a.0.total_cmp(&b.0));
                        let Some((_, q)) = next else { break };
                        line.push(q);
                        p = q;
                    }
                    line
                };
                let (left, right) = (trace(pair[0]), trace(pair[1]));
                let limit = station(*left.last().unwrap()).min(station(*right.last().unwrap())).min(30.0);
                let mut previous = [pair[0], pair[1]];
                let point = |line: &[Point], d: f64| {
                    let Some(w) = line.windows(2).find(|w| station(w[1]) >= d) else { return *line.last().unwrap() };
                    let t = ((d - station(w[0])) / (station(w[1]) - station(w[0]))).clamp(0.0, 1.0);
                    (w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t)
                };
                let converges = (1..=limit as usize).any(|s| distance(point(&left, s as f64), point(&right, s as f64)) < 3.0);
                let reach = if converges { limit } else { limit.min(width) };
                for i in 1..=reach.ceil() as usize {
                    let d = (i as f64).min(reach);
                    let (l, r) = (point(&left, d), point(&right, d));
                    if across(r) - across(l) > width + 2.0 {
                        break;
                    }
                    let taper = if converges { 0.0 } else { 0.5 * super::height::smoothstep(1.5, reach.max(1.6), d) };
                    let inset = |a: Point, b: Point| (a.0 + (b.0 - a.0) * taper, a.1 + (b.1 - a.1) * taper);
                    let next = [inset(l, r), inset(r, l)];
                    result.push([previous[0], previous[1], next[1], next[0]]);
                    previous = next;
                    if distance(l, r) < 2.0 {
                        break;
                    }
                }
            }
        }
        result
    }

    /// Keep close but separate parallel bridges independent. Vector tiles can
    /// omit the layer, so match their centre lines to tagged spans first.
    fn assemble_platforms(&mut self, route: &Route, scenery: &Scenery, ridden: &[usize]) {
        use super::buildings::{inside, signed_area};
        use super::InfrastructureKind;

        let local = |line: &[[f64; 2]]| line.iter().map(|p| route.to_local(p[0], p[1])).collect::<Vec<_>>();
        let spans: Vec<_> = scenery.infrastructure.iter().filter(|w| w.kind == InfrastructureKind::Span).map(|w| (w.layer, local(&w.line))).collect();
        let layers: Vec<_> = self
            .decks
            .iter()
            .map(|deck| {
                let at = deck.line[deck.line.len() / 2];
                let (a, b) = (deck.line[0], *deck.line.last().unwrap());
                let (dx, dz) = (b.0 - a.0, b.1 - a.1);
                spans
                    .iter()
                    .flat_map(|(layer, line)| line.windows(2).map(move |w| (*layer, w)))
                    .filter_map(|(layer, w)| {
                        let (tx, tz) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
                        let d = to_segment(at, w[0], w[1]);
                        (d < 1.5 && (dx * tx + dz * tz).abs() > 0.9 * dx.hypot(dz) * tx.hypot(tz)).then_some((d, layer))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, layer)| layer)
            })
            .collect();

        for outline in scenery.infrastructure.iter().filter(|w| w.kind == InfrastructureKind::Bridge) {
            if outline.line.len() < 4 || outline.line.first() != outline.line.last() {
                continue;
            }
            let mut ring = local(&outline.line[..outline.line.len() - 1]);
            ring.dedup();
            let area = signed_area(&ring);
            if area.abs() < 1.0 {
                continue;
            }
            if area < 0.0 {
                ring.reverse();
            }
            let members: Vec<_> = self
                .decks
                .iter()
                .enumerate()
                .filter(|(i, deck)| {
                    if deck.platform.is_some() || layers[*i].is_some_and(|l| l != outline.layer) {
                        return false;
                    }
                    let line = &deck.line;
                    // Both banks must belong to this polygon. A single intersection
                    // with a structure overhead does not make it part of the deck.
                    let covers = |p: (f64, f64)| inside(&ring, p.0, p.1) || (0..ring.len()).any(|i| to_segment(p, ring[i], ring[(i + 1) % ring.len()]) <= 0.6);
                    covers(line[0]) && covers(*line.last().unwrap()) && covers(line[line.len() / 2])
                })
                .map(|(i, _)| i)
                .collect();
            if members.len() < 2 {
                continue;
            }
            let own = members.iter().copied().find(|i| ridden.contains(i));
            let reference = &self.decks[own.unwrap_or(members[0])];
            let axis = [reference.line[0], *reference.line.last().unwrap()];
            let shared = own.and_then(|i| self.decks[i].shared_span);
            let tracks = members.iter().any(|&i| self.decks[i].kind.is_rail());
            let approaches = self.tram_approaches(&members, axis);
            for i in members {
                self.decks[i].platform = Some(self.platforms.len());
                self.decks[i].shared_span = shared;
            }
            let reach = ring.iter().map(|&p| to_segment(p, axis[0], axis[1])).fold(0.0, f64::max);
            self.platforms.push(BridgePlatform { ring, axis, ridden: shared, reach, approaches, tracks });
        }
        // A neighbouring span across a different structure must not inherit
        // the route grade just because its centre line is within 20 metres.
        for deck in &mut self.decks {
            if deck.platform.is_none() && deck.shared_span.is_some() && self.platforms.iter().any(|p| p.ridden == deck.shared_span) {
                deck.shared_span = None;
            }
        }
    }

    /// Lays out one road as strips.
    fn add_road(&mut self, beside: &Beside, road: &Chain, points: &[(f64, f64)], nearest_road: &[f64], nearby: &NearbyRoadDetails) {
        let kind = road.kind;
        if points.len() < 2 {
            return;
        }
        let n = points.len();
        let profile_line = if self.road_ride && !matches!(kind, RoadKind::Steps) {
            let index = self.profile_lines.len();
            self.profile_lines.push(points.to_vec());
            Some(index)
        } else {
            None
        };
        // On a loop the last point is the first again.
        let closed = road.closed && n > 3;
        let unit = |a: (f64, f64), b: (f64, f64)| {
            let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
            ((b.0 - a.0) / len, (b.1 - a.1) / len)
        };
        // Direction of travel into and out of each point.
        let headings = |i: usize| {
            let before = if i > 0 {
                Some(i - 1)
            } else if closed {
                Some(n - 2)
            } else {
                None
            };
            let after = if i + 1 < n {
                Some(i + 1)
            } else if closed {
                Some(1)
            } else {
                None
            };
            let (u, v) = (before.map(|k| unit(points[k], points[i])), after.map(|k| unit(points[i], points[k])));
            (u.or(v).unwrap(), v.or(u).unwrap())
        };
        // Sideways at each point, lengthened at bends so the road keeps its width through them.
        let side = |i: usize| {
            let (u, v) = headings(i);
            let (tx, tz) = (u.0 + v.0, u.1 + v.1);
            let len = tx.hypot(tz).max(1e-9);
            let mitre = (2.0 / len).min(1.5);
            (tz / len * mitre, -tx / len * mitre)
        };
        let mut details: Vec<_> = points.windows(2).map(|p| nearby.find(kind, p[0], p[1]).unwrap_or_default()).collect();
        if self.road_ride && kind.marked() {
            // Fill a small hole only between identical observations on this
            // very same chain. A known one-lane exit is a hard boundary.
            let missing: Vec<_> = details.iter().map(|d| *d == CarriagewayDetail::default()).collect();
            for (from, to, absent) in super::surface::runs(&missing) {
                if absent && from > 0 && to < details.len() && details[from - 1] == details[to] {
                    let span: f64 = points[from..=to].windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
                    if span <= 32.0 {
                        let same = details[from - 1];
                        details[from..to].fill(same);
                    }
                }
            }
            if details.iter().all(|d| d.lanes.is_none() && d.width.is_none()) {
                let lanes = nearby.divided_lanes(road, points);
                for detail in &mut details {
                    detail.lanes = lanes;
                }
            }
        }
        let half_at = |j: usize| details.get(j).and_then(|detail| detail.width).unwrap_or_else(|| kind.width()) / 2.0;
        // The stretches that are the road the route is on are drawn already.
        let ridden_ring = self.road_ride && road.closed && road.oneway;
        let same: Vec<bool> = beside.shadowed(road, points, self.road_ride).into_iter().map(|claim| claim.is_some_and(|(i, d)| ridden_ring || d <= nearest_road[i] + 1.0)).collect();
        let length = |i: usize| (points[i + 1].0 - points[i].0).hypot(points[i + 1].1 - points[i].1);
        let mut along = 0.0;
        for i in 0..n - 1 {
            let (a, b) = (points[i], points[i + 1]);
            let len = length(i);
            let ends = (along, along + len);
            along += len;
            if same[i] && !(self.road_ride && super::pavement::profile_kind(kind)) {
                continue;
            }
            let (na, nb) = (side(i), side(i + 1));
            let [ha, hb] = [(half_at(i.saturating_sub(1)) + half_at(i)) / 2.0, (half_at(i) + half_at((i + 1).min(n - 2))) / 2.0];
            let lanes = details[i].lanes;
            let appearance = nearby.appearance(kind, a, b);
            let edged = kind.marked() && lanes != Some(1);
            // Fixed width rails, or a full-width pavement with optional narrow edge casing.
            let mut ribbons = vec![(0.0, [ha, hb], false, edged)];
            if edged {
                ribbons.push((0.0, [ha - EDGE_LINE, hb - EDGE_LINE], false, false));
            }
            if kind.is_rail() {
                ribbons.extend([(-GAUGE / 2.0, [RAIL_HEAD / 2.0; 2], true, false), (GAUGE / 2.0, [RAIL_HEAD / 2.0; 2], true, false)]);
            }
            for (offset, half, steel, casing) in ribbons {
                let at = |p: (f64, f64), n: (f64, f64), across: f64| (p.0 + n.0 * (offset + across), p.1 + n.1 * (offset + across));
                let corners = [at(a, na, -half[0]), at(a, na, half[0]), at(b, nb, half[1]), at(b, nb, -half[1])];
                self.add_strip(
                    beside,
                    RoadStrip {
                        a,
                        b,
                        corners,
                        along: ends,
                        half: offset.abs() + half[0].max(half[1]),
                        kind,
                        steel,
                        joins: false,
                        oneway: road.oneway,
                        casing,
                        cap: false,
                        lanes,
                        appearance,
                        profile_segment: profile_line.map(|line| (line, i)),
                    },
                );
            }
            // A bend too sharp to mitre is rounded off with a patch.
            let (u, v) = headings(i);
            if !kind.is_rail() && u.0 * v.0 + u.1 * v.1 < 0.3 {
                self.add_cap(beside, a, kind, ha, edged, appearance);
            }
        }
    }

    /// A round patch of a road's surface (and of its edge line, if it has one).
    fn add_cap(&mut self, beside: &Beside, at: (f64, f64), kind: RoadKind, half: f64, edged: bool, appearance: StreetAppearance) {
        let cap = |half: f64, casing: bool| RoadStrip {
            a: at,
            b: at,
            corners: [at; 4],
            along: (0.0, 0.0),
            half,
            kind,
            steel: false,
            joins: false,
            oneway: true,
            casing,
            cap: true,
            lanes: None,
            appearance,
            profile_segment: None,
        };
        if edged {
            self.add_strip(beside, cap(half, true));
            self.add_strip(beside, cap(half - EDGE_LINE, false));
        } else {
            self.add_strip(beside, cap(half, false));
        }
    }

    /// Files a strip under every chunk it can affect: those it lies in, and those whose ground it smooths.
    fn add_strip(&mut self, beside: &Beside, mut strip: RoadStrip) {
        let reach = if strip.cap { strip.half } else { 0.0 };
        strip.joins = !strip.kind.is_rail() && resample(&[strip.a, strip.b], 10.0).iter().any(|&p| beside.nearest(p, Beside::CELL).is_some());
        let margin = reach + CALM_TO + 2.0 * CELL;
        let chunk = |v: f64| (v / CHUNK).floor() as i32;
        let span = |c: usize| {
            let values = strip.corners.map(|p| if c == 0 { p.0 } else { p.1 });
            (chunk(values.iter().cloned().fold(f64::MAX, f64::min) - margin), chunk(values.iter().cloned().fold(f64::MIN, f64::max) + margin))
        };
        let (xs, zs) = (span(0), span(1));
        let index = self.road_strips.len() as u32;
        for cx in xs.0..=xs.1 {
            for cz in zs.0..=zs.1 {
                self.road_index.entry((cx, cz)).or_default().push(index);
            }
        }
        self.road_strips.push(strip);
    }

    /// For a point on another road: the nearest point of the route's centre line, where the
    /// route runs on the ground. `None` if the route isn't near.
    pub(super) fn beside_route(&self, route: &Route, p: (f64, f64)) -> Option<Kerb> {
        self.beside_route_within(route, p, Beside::CELL)
    }

    pub(super) fn beside_route_within(&self, route: &Route, p: (f64, f64), reach: f64) -> Option<Kerb> {
        let i = Beside { route, cells: HashMap::new() }.nearest_in(&self.route_cells, p, reach)?;
        if self.kinds[i] != OPEN {
            return None;
        }
        let mut best: Option<Kerb> = None;
        for k in i.saturating_sub(1)..(i + 1).min(route.n - 1) {
            let (a, b) = ((route.x[k], route.z[k]), (route.x[k + 1], route.z[k + 1]));
            let (dx, dz) = (b.0 - a.0, b.1 - a.1);
            let len = dx.hypot(dz).max(1e-9);
            let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dz) / (len * len)).clamp(0.0, 1.0);
            let foot = (a.0 + dx * t, a.1 + dz * t);
            let d = (p.0 - foot.0).hypot(p.1 - foot.1);
            if best.as_ref().is_none_or(|b| d < b.d) {
                let width = |j: usize| self.widths.get(j).copied().unwrap_or(super::ROAD_WIDTH);
                let half = (width(k) + (width(k + 1) - width(k)) * t) / 2.0;
                best = Some(Kerb { segment: k, progress: t, d, half, level: route.ele[k] as f64 + (route.ele[k + 1] as f64 - route.ele[k] as f64) * t, foot, heading: (dx / len, dz / len) });
            }
        }
        best
    }

    /// The pieces of other roads that reach into chunk `(cx, cz)`, in the order to paint them.
    pub(super) fn roads_in(&self, cx: i32, cz: i32) -> impl Iterator<Item = &RoadStrip> + Clone {
        self.road_index.get(&(cx, cz)).map_or(&[][..], |v| v).iter().map(|&k| &self.road_strips[k as usize])
    }

    /// Finds the bridges that cross over the route where it runs in the open.
    /// Returns the bridges that turned out not to.
    fn add_overbridges(&mut self, route: &Route, bridges: Vec<(Crossing, Vec<(f64, f64)>)>) -> Vec<(Crossing, Vec<(f64, f64)>)> {
        let mut spare = Vec::new();
        let mut hash: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for i in 0..route.n - 1 {
            hash.entry(bucket(route.x[i], route.z[i])).or_default().push(i);
        }
        for (bridge, mut line) in join(bridges) {
            let mut hit: Option<(usize, usize, f64)> = None;
            'search: for s in 0..line.len() - 1 {
                let (a, b) = (line[s], line[s + 1]);
                let (ca, cb) = (bucket(a.0, a.1), bucket(b.0, b.1));
                for ix in ca.0.min(cb.0) - 1..=ca.0.max(cb.0) + 1 {
                    for iz in ca.1.min(cb.1) - 1..=ca.1.max(cb.1) + 1 {
                        for &i in hash.get(&(ix, iz)).map_or(&[][..], |v| v) {
                            let (c, d) = ((route.x[i], route.z[i]), (route.x[i + 1], route.z[i + 1]));
                            let Some(t) = crossing(a, b, c, d) else { continue };
                            // Something that meets the route at a shallow angle is more likely the route's own bridge, mapped a little off.
                            let sin = ((b.0 - a.0) * (d.1 - c.1) - (b.1 - a.1) * (d.0 - c.0)).abs() / ((b.0 - a.0).hypot(b.1 - a.1) * (d.0 - c.0).hypot(d.1 - c.1)).max(1e-9);
                            // Nor does anything cross over the route at the ends of its own bridge: those are the
                            // footways and tram tracks that share it.
                            let around = i.saturating_sub(8)..(i + 9).min(route.n);
                            if sin >= 0.4 && self.kinds[around].iter().all(|&k| k == OPEN) {
                                hit = Some((s, i, t));
                                break 'search;
                            }
                        }
                    }
                }
            }
            let Some((s, i, t)) = hit else {
                spare.push((bridge, line));
                continue;
            };
            let at = (line[s].0 + (line[s + 1].0 - line[s].0) * t, line[s].1 + (line[s + 1].1 - line[s].1) * t);
            // The supports at either end must stand clear of the road beneath.
            let clear = bridge.width() / 2.0 + 9.0;
            for end in [true, false] {
                let (tip, next) = if end { (line[line.len() - 1], line[line.len() - 2]) } else { (line[0], line[1]) };
                let reach = (tip.0 - at.0).hypot(tip.1 - at.1);
                if reach < clear {
                    let len = (tip.0 - next.0).hypot(tip.1 - next.1).max(1e-9);
                    let moved = (tip.0 + (tip.0 - next.0) / len * (clear - reach), tip.1 + (tip.1 - next.1) / len * (clear - reach));
                    if end {
                        *line.last_mut().unwrap() = moved;
                    } else {
                        line[0] = moved;
                    }
                }
            }
            let (from, to) = (i.saturating_sub(2), (i + 3).min(route.n - 1));
            let top = route.ele[from..=to].iter().cloned().fold(f32::MIN, f32::max) as f64;
            self.overbridges.push(Overbridge { line, width: bridge.width(), deck: top + HEADROOM, rail: bridge.kind.is_rail() });
        }
        spare
    }

    /// Keep generated vegetation out of an entrance plus its verge.
    pub(super) fn near_gate(&self, x: f64, z: f64, margin: f64) -> bool {
        if self.gates.is_empty() {
            return false;
        }
        let (i, j) = ((x / BOUNDARY_CELL).floor() as i32, (z / BOUNDARY_CELL).floor() as i32);
        (-1..=1).any(|di| (-1..=1).any(|dj| self.gates.get(&(i + di, j + dj)).is_some_and(|gates| gates.iter().any(|&(u, v, half)| (x - u).hypot(z - v) < half + margin))))
    }

    /// Whether a mapped hedge, wall or fence passes within about `BOUNDARY_CELL` of `(x, z)`.
    pub(super) fn near_mapped_boundary(&self, x: f64, z: f64) -> bool {
        let (i, j) = ((x / BOUNDARY_CELL).floor() as i32, (z / BOUNDARY_CELL).floor() as i32);
        (-1..=1).any(|di| (-1..=1).any(|dj| self.boundary_cells.contains(&(i + di, j + dj))))
    }

    /// Whether map data was fetched for the place at local `(x, z)`.
    pub fn covers(&self, route: &Route, x: f64, z: f64) -> bool {
        if self.tiles.is_empty() {
            return false;
        }
        let (lat, lon) = route.to_lat_lon(x, z);
        let n = 2f64.powi(MAP_ZOOM as i32);
        let rad = lat.to_radians();
        let tile = ((lon + 180.0) / 360.0 * n, (1.0 - (rad.tan() + 1.0 / rad.cos()).ln() / PI) / 2.0 * n);
        self.tiles.contains(&(tile.0.floor() as u32, tile.1.floor() as u32))
    }
}

#[cfg(test)]
mod roundabout_tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};

    #[test]
    fn keeps_an_unridden_arc_at_a_tangent_exit() {
        let route = build_route("tangent exit", &[RawPoint { lat: 45.0, lon: 7.0, ele: None }, RawPoint { lat: 45.0, lon: 7.006, ele: None }]).unwrap();
        let points = [(-10.0, 0.5), (0.0, 0.0), (10.0, 2.0), (20.0, 8.5)];
        let ring = Chain { kind: RoadKind::Main, oneway: true, line: points.to_vec(), closed: true };
        let beside = Beside::new(&route);
        let matches = beside.shadowed(&ring, &points, true);
        assert!(matches[0].is_some());
        assert!(matches[1].is_some());
        assert!(matches[2].is_none());
    }
}

#[cfg(test)]
mod adjacent_carriageway_tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::parse_ways;

    #[test]
    fn frontage_requires_a_parallel_paved_arterial_and_separate_accesses() {
        let r = build_route("frontage", &[45., 45.0014].map(|lat| RawPoint { lat, lon: 7., ele: Some(100.) })).unwrap();
        let way = |a, b, kind, surface| {
            let geometry = [a, b].map(|(x, z)| {
                let (lat, lon) = r.to_lat_lon(x, z);
                serde_json::json!({"lat":lat,"lon":lon})
            });
            serde_json::json!({"tags":{"highway":kind,"surface":surface,"lanes":"4"},"geometry":geometry})
        };
        let mut elements = vec![way((12., -100.), (12., 100.), "secondary", "asphalt"), way((-10., -25.), (10., -25.), "service", "asphalt")];
        use crate::world::Surface;
        let surface = |items: &[serde_json::Value], ride| {
            let mapped = parse_ways(&serde_json::json!({"elements":items}).to_string()).unwrap();
            let road = route_road(&r, &Beside::new(&r), &vec![None; r.n], &mapped, &vec![true; r.n], ride);
            (road.surfaces[r.n / 2], road.marked[r.n / 2], road.widths[r.n / 2])
        };
        assert_eq!(surface(&elements, true).0, Surface::Dirt);
        elements.push(way((-10., 25.), (10., 25.), "footway", "paving_stones"));
        assert_eq!(surface(&elements, true), (Surface::Asphalt, false, 3.));
        assert_eq!(surface(&elements, false).0, Surface::Dirt);
        elements[0] = way((12., -100.), (12., 100.), "secondary", "gravel");
        assert_eq!(surface(&elements, true).0, Surface::Dirt);
    }

    #[test]
    fn tile_only_dividers_require_a_sustained_opposing_carriageway() {
        let start = RawPoint { lat: 45., lon: 7., ele: Some(100.) };
        let end = RawPoint { lat: 45.006, ..start };
        let route = build_route("divided road", &[start, end]).unwrap();
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let road = |x, sign| Road { kind: RoadKind::Main, oneway: true, bicycle: None, line: vec![geo(x, 100. * sign), geo(x, -100. * sign)] };
        for (x, sign, lanes) in [(18., -1., Some(2)), (18., 1., None), (11., -1., None)] {
            let scenery = Scenery { roads: vec![road(0., 1.), road(x, sign)], ..Default::default() };
            let scene = Scene::for_course(&route, &scenery, true);
            assert!(scene.road_strips.iter().any(|s| !s.cap && s.lanes == lanes));
            assert!(scene.road_strips.iter().filter(|s| !s.cap).all(|s| s.lanes == lanes));
        }
    }

    #[test]
    fn four_lane_bridge_keeps_its_width_and_placement_up_to_a_link() {
        use super::super::{World, PLAIN_ASPHALT};
        use std::sync::Arc;
        let start = RawPoint { lat: 45., lon: 7., ele: Some(100.) };
        let end = RawPoint { lat: 45.006, ..start };
        let route = Arc::new(build_route("wide bridge", &[start, end]).unwrap());
        let geo = |z| {
            let (lat, lon) = route.to_lat_lon(0., z);
            [lat, lon]
        };
        let way = |a, b, highway: &str, lanes: &str| {
            let geometry = [geo(a), geo(b)].map(|[lat, lon]| serde_json::json!({"lat":lat,"lon":lon}));
            serde_json::json!({"tags":{"highway":highway,"lanes":lanes,"oneway":"yes","surface":"asphalt"},"geometry":geometry})
        };
        let tags = serde_json::json!({"elements":[way(200.,-50.,"primary","4"),way(-50.,-200.,"secondary_link","1")]});
        let road = |a, b| Road { kind: RoadKind::Main, oneway: true, bicycle: None, line: vec![geo(a), geo(b)] };
        let bridge = Crossing { tunnel: false, kind: RoadKind::Main, line: vec![geo(50.), geo(-50.)] };
        let scenery = Scenery { roads: vec![road(200., 50.), road(-50., -200.)], crossings: vec![bridge], ways: parse_ways(&tags.to_string()).unwrap(), ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0., Some(&scenery), &[], true);
        let sample = route.n / 2;
        assert_eq!(world.scene.kinds[sample], BRIDGE);
        assert_eq!(world.scene.paint_lanes[sample], Some(4));
        assert_eq!(world.road().looks[sample], PLAIN_ASPHALT);
        assert!((world.half_width(sample + 8) * 2. - 13.5).abs() < 0.01);
        assert!((world.half_width(sample + 13) * 2. - 3.75).abs() < 0.01);
        assert!((world.rider_offset(sample) - 5.0625).abs() < 0.01);
        let mesh = world.structures().lit;
        let expected = (world.field.road_elevation(sample) + super::super::ROAD_LIFT + 0.025) as f32;
        for divider in [-3.375, 0., 3.375] {
            assert!(mesh.positions.chunks_exact(3).any(|p| (p[0] - divider).abs() < 0.09 && p[2].abs() < 25. && (p[1] - expected).abs() < 0.01));
        }
        // The same three dividers remain on a common motorway platform,
        // even though the two carriageways are separate ways.
        let mut common = scenery.clone();
        let other = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        common.crossings.push(Crossing { tunnel: false, kind: RoadKind::Main, line: vec![other(15., -50.), other(15., 50.)] });
        common.infrastructure.push(super::super::Infrastructure {
            kind: super::super::InfrastructureKind::Bridge,
            layer: 1,
            line: vec![other(-7., -50.), other(22., -50.), other(22., 50.), other(-7., 50.), other(-7., -50.)],
        });
        let shared = World::with_map_course(route.clone(), None, 0., Some(&common), &[], true);
        assert!(shared.scene.common_deck(sample));
        let shared_mesh = shared.structures().lit;
        for divider in [-3.375, 0., 3.375] {
            assert!(shared_mesh.positions.chunks_exact(3).any(|p| (p[0] - divider).abs() < 0.09 && p[2].abs() < 25. && (p[1] - expected).abs() < 0.01));
        }
        let plain = World::with_map_course(route, None, 0., Some(&Scenery { ways: vec![], ..scenery }), &[], true);
        assert!((plain.half_width(sample) * 2. - RoadKind::Main.width()).abs() < 0.01);
        assert!((plain.rider_offset(sample) - RoadKind::Main.width() / 4.).abs() < 0.01);
        assert_eq!(plain.road().looks[sample], super::super::Surface::Asphalt as u8);
    }

    #[test]
    fn parallel_carriageways_keep_their_own_width_lanes_and_transitions() {
        let start = RawPoint { lat: 45.0, lon: 7.0, ele: Some(100.0) };
        let end = RawPoint { lat: 45.004, lon: 7.0, ele: Some(100.0) };
        let route = build_route("parallel carriageways", &[start, end]).unwrap();
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let road = |x| Road { kind: RoadKind::Main, oneway: true, bicycle: None, line: vec![geo(x, 100.), geo(x, -100.)] };
        let way = |x, from, to, tags: serde_json::Value| {
            let geometry = [geo(x, from), geo(x, to)].map(|[lat, lon]| serde_json::json!({"lat":lat,"lon":lon}));
            serde_json::json!({"tags":tags,"geometry":geometry})
        };
        let reply = serde_json::json!({"elements":[
            way(20.,100.,-100.,serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"3","width":"9.6"})),
            way(32.,100.,0.,serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"3"})),
            way(32.,0.,-100.,serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"2"})),
            way(45.,100.,-100.,serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"3","lane_markings":"no"})),
        ]});
        let scenery = Scenery { roads: vec![road(20.), road(21.8), road(32.), road(45.), road(58.)], ways: parse_ways(&reply.to_string()).unwrap(), ..Default::default() };
        let scene = Scene::for_course(&route, &scenery, true);
        let width = |x: f64, z: f64, lanes| {
            let strip = scene
                .road_strips
                .iter()
                .filter(|s| !s.cap && (s.a.0 - x).abs() < 0.02 && (s.casing || lanes == Some(1)) && s.lanes == lanes)
                .min_by(|a, b| (a.a.1 - z).abs().total_cmp(&(b.a.1 - z).abs()))
                .unwrap();
            assert!((strip.a.1 - z).abs() < 10.0);
            strip.half * 2.0
        };
        assert!((width(20., 50., Some(3)) - 9.6).abs() < 0.02);
        assert!((width(32., 50., Some(3)) - 10.25).abs() < 0.02);
        assert!((width(32., -50., Some(2)) - 7.0).abs() < 0.02);
        assert!((width(45., 50., Some(1)) - 10.25).abs() < 0.02);
        assert!((width(21.8, 50., None) - RoadKind::Main.width()).abs() < 0.02);
        assert!((width(58., 50., None) - RoadKind::Main.width()).abs() < 0.02);

        let race = Scene::new(&route, &scenery);
        assert!(race.road_strips.iter().all(|s| s.lanes.is_none()));
    }
}
