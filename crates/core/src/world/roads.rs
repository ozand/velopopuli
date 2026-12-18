//! Lays the roads, paths and railways around the route. Terrain triangles define
//! the chunk and water boundaries. Profiled pavement uses its own grade within
//! those boundaries, with a supporting edge wherever terrain falls away.

mod markings;
pub(super) use markings::RoadMarks;

use super::height::smoothstep;
use super::mesh::TriMesh;
use super::scenery::{Kerb, RoadStrip};
use super::{CELLS, ROAD_LIFT};

/// Height above terrain. The road and its markings are painted in order,
/// then a depth-only pass hides water behind them.
const LIFT: f64 = 0.05;
/// The first texture panel preserves the fallback centre line and blank sample.
// waysTexture() shares the 8 paint panels and the five route surface
// textures between WebGL and the native renderer. Surface discriminants
// address the unmarked panels in precisely the same order as the GPX.
const PAINT_PANELS: f64 = 8.0;
const WAY_PANELS: f64 = PAINT_PANELS + super::Surface::ALL.len() as f64;
const MARKED_SPAN: f64 = 0.375 / WAY_PANELS;
const BLANK: f64 = 0.9 / WAY_PANELS;
/// Leave a margin for filtering across the sides of each texture panel.
const LANE_PANEL_INSET: f64 = 8.0 / 128.0;
/// Metres of road per repeat of the texture, which is one dash of centre line and the gap after it.
const DASH_PERIOD: f64 = 12.0;
const STEEL: [f64; 3] = [0.20, 0.19, 0.19];
/// Dark edge of paved roadbed, already in linear colour space.
const ROADBED: [f32; 3] = [0.088, 0.077, 0.065];
/// Road paint.
const PAINT: [f64; 3] = [0.91, 0.91, 0.89];
/// Where a road meets the route it is cut into slices this long, so that it can be shaped to the junction.
const SLICE: f64 = 1.0;
/// A side road comes up from the verge to the route's tarmac over this distance from its edge…
const RAMP: f64 = 3.0;
/// …and runs this far onto it, as the mouth of the junction.
const MOUTH: f64 = 0.5;
/// A road running the same way as the route, within this cosine, is cut off at the route's edge instead.
const ALONGSIDE: f64 = 0.8;
/// Along the texture, a place between two dashes of the centre line.
const NO_DASH: f64 = 0.3;
const CAP_SIDES: usize = 12;

/// A corner of a piece of road: position in metres, then texture coordinates.
type Point = [f64; 4];

struct Grade<'a> {
    strip: &'a RoadStrip,
    normal: [f64; 3],
    support: bool,
}

/// A chunk's ground as built: heights on its padded grid, normals on its own vertices.
pub(super) struct Ground<'a> {
    pub x0: f64,
    pub z0: f64,
    pub cell: f64,
    /// Margin of the padded grid, in cells.
    pub m: usize,
    pub pad: usize,
    pub h: &'a [f64],
    pub normals: &'a [f32],
    pub wet: &'a [bool],
    pub trench: &'a [bool],
    /// For a point: the nearest point of the route's centre line, where the route is on the ground nearby.
    pub route: &'a dyn Fn((f64, f64)) -> Option<Kerb>,
    /// Surface elevation (including road lift) on a profiled pavement strip.
    pub profile: &'a dyn Fn(&RoadStrip, (f64, f64)) -> Option<f64>,
    /// A separate paved strip also covers this edge at a same-level joint.
    pub on_apron: &'a dyn Fn((f64, f64)) -> bool,
    pub verge_limit: &'a dyn Fn(&RoadStrip, (f64, f64), (f64, f64)) -> Option<[f64; 3]>,
    pub covered_edge: &'a dyn Fn(&RoadStrip, (f64, f64)) -> bool,
    pub road_ride: bool,
    pub left_traffic: bool,
    pub rider_near: &'a dyn Fn((f64, f64)) -> bool,
}

/// Keeps the part of a polygon where `inside` is not negative (Sutherland–Hodgman, one edge).
fn cut(polygon: &[Point], inside: impl Fn(&Point) -> f64, out: &mut Vec<Point>) {
    out.clear();
    for k in 0..polygon.len() {
        let (a, b) = (polygon[k], polygon[(k + 1) % polygon.len()]);
        let (da, db) = (inside(&a), inside(&b));
        if da >= 0.0 {
            out.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            out.push([0, 1, 2, 3].map(|c| a[c] + (b[c] - a[c]) * t));
        }
    }
}

/// For a mapped lane count, use the same band width at both strip ends, so the
/// separators follow the road through bends and independent terrain chunks.
fn lane_panel(lanes: Option<u8>) -> Option<(f64, f64)> {
    let count = lanes.filter(|&n| (2..=8).contains(&n))?;
    Some(panel_span(f64::from(count - 1)))
}

fn panel_span(start: f64) -> (f64, f64) {
    ((start + LANE_PANEL_INSET) / WAY_PANELS, (start + 1.0 - LANE_PANEL_INSET) / WAY_PANELS)
}

/// A surface street in this chunk. The outer casing sets the sidewalk cut,
/// while the inner asphalt supplies the paint grade.
struct Street<'a> {
    strip: &'a RoadStrip,
    bounds: [f64; 4],
}

impl Street<'_> {
    fn overlaps(&self, points: &[Point]) -> bool {
        let [left, right, top, bottom] = self.bounds;
        !(points.iter().all(|p| p[0] <= left) || points.iter().all(|p| p[0] >= right) || points.iter().all(|p| p[1] <= top) || points.iter().all(|p| p[1] >= bottom))
    }

    /// Split on each edge. Every outside fragment is final, the remainder
    /// inside all four edges is the crossing area.
    fn split(&self, mut polygon: Vec<Point>, mut outside: Option<&mut Vec<Vec<Point>>>) -> Vec<Point> {
        let corners = self.strip.corners;
        let mut next = Vec::new();
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            let cross = |x, z| (b.0 - a.0) * (z - a.1) - (b.1 - a.1) * (x - a.0);
            let winding = cross((self.strip.a.0 + self.strip.b.0) * 0.5, (self.strip.a.1 + self.strip.b.1) * 0.5).signum();
            let distance = |p: &Point| winding * cross(p[0], p[1]);
            if let Some(pieces) = outside.as_deref_mut() {
                let mut piece = Vec::new();
                cut(&polygon, |p| -distance(p), &mut piece);
                if piece.len() >= 3 {
                    pieces.push(piece);
                }
            }
            cut(&polygon, distance, &mut next);
            std::mem::swap(&mut polygon, &mut next);
            if polygon.len() < 3 {
                break;
            }
        }
        polygon
    }
}

/// Retain the pieces outside all applicable street footprints. The flag
/// distinguishes a real cut from an overlapping bounding box.
fn outside_streets(polygon: Vec<Point>, streets: &[Street<'_>], applies: impl Fn(&RoadStrip) -> bool) -> (Vec<Vec<Point>>, bool) {
    let mut pieces = vec![polygon];
    let mut clipped = false;
    for street in streets.iter().filter(|s| applies(s.strip)) {
        if pieces.iter().all(|p| !street.overlaps(p)) {
            continue;
        }
        let mut next = Vec::new();
        for polygon in pieces {
            if street.overlaps(&polygon) {
                clipped |= street.split(polygon, Some(&mut next)).len() >= 3;
            } else {
                next.push(polygon);
            }
        }
        pieces = next;
        if pieces.is_empty() {
            break;
        }
    }
    (pieces, clipped)
}

// A small ambient tint on the existing road mesh. The survey does not
// locate individual lamps and therefore never creates additional fixtures.
pub(super) fn street_colour(base: [f32; 3], appearance: super::surface::StreetAppearance) -> [f32; 3] {
    let light = match appearance.lit {
        Some(true) => [1.12, 1.09, 1.04],
        Some(false) => [0.94; 3],
        None => [1.; 3],
    };
    std::array::from_fn(|i| base[i] * light[i] * appearance.tone())
}

impl Ground<'_> {
    pub(super) fn lay_network<'a>(&self, mesh: &mut TriMesh, strips: impl Iterator<Item = &'a RoadStrip> + Clone, crossings: &[Vec<(f64, f64)>], marks: &RoadMarks) {
        use super::RoadKind;
        let streets: Vec<_> = strips
            .clone()
            .filter(|s| self.road_ride && !s.cap && matches!(s.kind, RoadKind::Service | RoadKind::Minor | RoadKind::Main | RoadKind::Major))
            .map(|strip| {
                let mut bounds = [f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY];
                for (x, z) in strip.corners {
                    bounds = [bounds[0].min(x), bounds[1].max(x), bounds[2].min(z), bounds[3].max(z)];
                }
                Street { strip, bounds }
            })
            .collect();
        let mut rails = Vec::new();
        for strip in strips {
            if self.road_ride && strip.kind == RoadKind::Tram {
                if strip.steel {
                    rails.push(strip);
                } else {
                    self.tram_bed(mesh, strip, &streets);
                }
            } else {
                self.lay(mesh, strip, &streets);
            }
        }
        marks.draw(self, mesh, &streets);
        // Keep stripes on the carriageway mesh, after the road texture. A
        // standalone footway or a bridge has no surface street to paint here.
        for line in crossings {
            let mut along = 0.0;
            for segment in line.windows(2) {
                let (a, b) = (segment[0], segment[1]);
                let (dx, dz) = (b.0 - a.0, b.1 - a.1);
                let length = dx.hypot(dz);
                if length < 1e-6 {
                    continue;
                }
                let end = along + length;
                let margin = 1.5;
                if a.0.max(b.0) >= self.x0 - margin && a.1.max(b.1) >= self.z0 - margin && a.0.min(b.0) <= self.x0 + super::CHUNK + margin && a.1.min(b.1) <= self.z0 + super::CHUNK + margin {
                    let point = |station: f64, side: f64| [a.0 + ((station - along) * dx + side * dz) / length, a.1 + ((station - along) * dz - side * dx) / length, BLANK, 0.0];
                    // Maintain stripe phase through every intermediate OSM vertex.
                    for k in along.floor() as usize..end.ceil() as usize {
                        let from = (k as f64).max(along);
                        let to = (k as f64 + 0.5).min(end);
                        if from >= to {
                            continue;
                        }
                        let bar = [point(from, -margin), point(from, margin), point(to, margin), point(to, -margin)];
                        for street in streets.iter().filter(|s| !s.strip.casing && s.overlaps(&bar)) {
                            let paint = street.split(bar.to_vec(), None);
                            if paint.len() >= 3 {
                                if let Some(mut grade) = self.grade(street.strip) {
                                    grade.support = false;
                                    self.drape(mesh, &paint, PAINT.map(|v| v.powf(2.2) as f32), false, Some(&grade));
                                }
                            }
                        }
                    }
                }
                along = end;
            }
        }
        // A painted pedestrian crossing must leave both rail heads visible.
        for rail in rails {
            self.lay(mesh, rail, &streets);
        }
    }

    /// Only tightly flanking one-way carriageways justify filling the gap
    /// between tracks. A parallel street on one side leaves a reserved bed.
    fn tram_median(strip: &RoadStrip, streets: &[Street<'_>]) -> Option<[f64; 2]> {
        let middle = ((strip.a.0 + strip.b.0) / 2., (strip.a.1 + strip.b.1) / 2.);
        let (dx, dz) = (strip.b.0 - strip.a.0, strip.b.1 - strip.a.1);
        let len = dx.hypot(dz).max(1e-6);
        let mut edges = [f64::INFINITY; 2];
        for road in streets.iter().map(|s| s.strip).filter(|s| s.oneway && s.kind.marked() && !s.casing) {
            let (rx, rz) = (road.b.0 - road.a.0, road.b.1 - road.a.1);
            if (dx * rx + dz * rz).abs() < 0.95 * len * rx.hypot(rz) {
                continue;
            }
            let foot = super::scenery::nearest_on_segment(middle, road.a, road.b);
            let (x, z) = (foot.0 - middle.0, foot.1 - middle.1);
            if (x * dx + z * dz).abs() > 1.5 * len || x.hypot(z) > 9.0 {
                continue;
            }
            let lateral = (x * dz - z * dx) / len;
            let index = usize::from(lateral > 0.);
            edges[index] = edges[index].min(lateral.abs() - road.half);
        }
        // A pair of tracks plus lateral clearance fits between the kerbs
        // of two narrow streets. Wider reservations keep their own ballast.
        (edges[0].max(0.) + edges[1].max(0.) <= 9.0).then_some(edges)
    }

    fn tram_bed(&self, mesh: &mut TriMesh, strip: &RoadStrip, streets: &[Street<'_>]) {
        let median = Self::tram_median(strip, streets);
        let mut corners = strip.corners;
        if let Some(edges) = median {
            for (i, p) in corners.iter_mut().enumerate() {
                let centre = if i < 2 { strip.a } else { strip.b };
                let edge = edges[usize::from(i == 1 || i == 2)];
                let scale = (edge + 0.2).clamp(strip.half, 3.8) / strip.half;
                *p = (centre.0 + (p.0 - centre.0) * scale, centre.1 + (p.1 - centre.1) * scale);
            }
        }
        // Cut the bed at ground pavement, leaving lane paint and the street
        // visible between the steel rails, including at a transverse crossing.
        let polygon = corners.map(|(x, z)| [x, z, BLANK, 0.]).to_vec();
        let (pieces, _) = outside_streets(polygon, streets, |s| !s.casing);
        if pieces.is_empty() {
            return;
        }
        let mut grade = self.grade(strip);
        if let Some(g) = grade.as_mut() {
            g.support = median.is_none();
        }
        let paved = median.is_some() || (self.on_apron)(strip.a) || (self.on_apron)(strip.b);
        let colour = if paved { super::RoadKind::Main.colour() } else { strip.kind.colour() };
        for polygon in pieces {
            self.drape(mesh, &polygon, colour.map(|v| v.powf(2.2) as f32), false, grade.as_ref());
        }
    }

    fn grade<'s>(&self, strip: &'s RoadStrip) -> Option<Grade<'s>> {
        let start = (self.profile)(strip, strip.a).filter(|height| height.is_finite())?;
        let end = (self.profile)(strip, strip.b).filter(|height| height.is_finite())?;
        let (dx, dz) = (strip.b.0 - strip.a.0, strip.b.1 - strip.a.1);
        let length = dx.hypot(dz);
        let slope = if length > 1e-6 { (end - start) / length } else { 0.0 };
        let norm = (1.0 + slope * slope).sqrt();
        let normal = [-slope * dx / length.max(1e-6) / norm, 1.0 / norm, -slope * dz / length.max(1e-6) / norm];
        let outside = strip.casing || !(strip.kind.marked() && strip.lanes != Some(1));
        Some(Grade { strip, normal, support: outside && !strip.cap && !strip.steel })
    }

    /// Adds the part of `strip` that lies in this chunk to `mesh`.
    fn lay(&self, mesh: &mut TriMesh, strip: &RoadStrip, streets: &[Street<'_>]) {
        let grade = self.grade(strip);
        let material = strip.appearance.road_surface.filter(|_| self.road_ride && !strip.steel);
        let unsealed = matches!(material, Some(super::Surface::Gravel | super::Surface::Dirt));
        let panel = lane_panel(strip.lanes);
        let marked = (strip.kind.marked() || panel.is_some()) && !strip.casing && !strip.cap && !unsealed;
        let surface = if strip.steel {
            STEEL
        } else if strip.casing && !unsealed && !(self.on_apron)(strip.a) && !(self.on_apron)(strip.b) {
            PAINT
        } else {
            material.map_or_else(|| strip.kind.colour(), super::Surface::pavement_colour)
        }
        .map(|v| v.powf(2.2) as f32);
        // Keep painted lanes on paved streets. A compacted or earth road
        // does not acquire stripes just because its class implies two lanes.
        let (colour, left, right) = if marked {
            let (left, right) = panel.unwrap_or((0.0, MARKED_SPAN));
            let gain = match material {
                Some(super::Surface::Concrete | super::Surface::Cobbles) => std::array::from_fn(|i| surface[i] / (super::RoadKind::Main.colour()[i].powf(2.2) as f32)),
                _ => [1.; 3],
            };
            (gain, left, right)
        } else if let Some(s) = material.filter(|_| !strip.casing) {
            let (left, right) = panel_span(PAINT_PANELS + f64::from(s as u8));
            ([1.; 3], left, right)
        } else {
            (surface, BLANK, BLANK)
        };
        let colour = if strip.steel || strip.casing { colour } else { street_colour(colour, strip.appearance) };
        let c = &strip.corners;
        let between = |a: (f64, f64), b: (f64, f64), t: f64| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let no_dividers = marked && panel.is_none() && (strip.oneway || strip.lanes == Some(1));
        let along = |t: f64| if no_dividers { NO_DASH } else { (strip.along.0 + (strip.along.1 - strip.along.0) * t) / DASH_PERIOD };
        let piece = |start: f64, end: f64| -> [Point; 4] {
            [
                (between(c[0], c[3], start), left, along(start)),
                (between(c[1], c[2], start), right, along(start)),
                (between(c[1], c[2], end), right, along(end)),
                (between(c[0], c[3], end), left, along(end)),
            ]
            .map(|(p, s, t)| [p.0, p.1, s, t])
        };
        let round = || -> Vec<Point> {
            // A corner patch has no longitudinal axis. Sample a neutral
            // interior texel instead of stretching tracks across another arm.
            let u = left + (right - left) * 0.4;
            (0..CAP_SIDES)
                .map(|k| {
                    let angle = k as f64 / CAP_SIDES as f64 * std::f64::consts::TAU;
                    [strip.a.0 + angle.cos() * strip.half, strip.a.1 + angle.sin() * strip.half, u, 0.4]
                })
                .collect()
        };
        let walking = strip.kind.is_path() || strip.kind == super::RoadKind::Pedestrian;
        let motor = matches!(strip.kind, super::RoadKind::Service | super::RoadKind::Minor | super::RoadKind::Main | super::RoadKind::Major);
        // Treat each overlay like the pavement it belongs to. In particular,
        // a divided path must stop at a crossing rather than paint over it.
        if self.road_ride && !strip.cap && !strip.casing && !strip.steel {
            let mut split = false;
            strip.appearance.bands(strip.half * 2., self.left_traffic, |from, to, tint| {
                let band = [between(c[0], c[1], from), between(c[0], c[1], to), between(c[3], c[2], to), between(c[3], c[2], from)].map(|p| [p.0, p.1, BLANK, BLANK]);
                let tint = street_colour(tint.map(|v| v.powf(2.2) as f32), strip.appearance);
                if walking {
                    split = true;
                    for piece in outside_streets(band.to_vec(), streets, |_| true).0 {
                        self.drape(mesh, &piece, tint, false, grade.as_ref());
                    }
                } else {
                    // Paint the main strip once before adding the edge strips.
                    if !split {
                        self.drape(mesh, &piece(0., 1.), colour, false, grade.as_ref());
                        split = true;
                    }
                    self.drape(mesh, &band, tint, false, grade.as_ref());
                }
            });
            if split {
                return;
            }
        }
        if !streets.is_empty() && (walking || strip.casing) {
            let polygon = if strip.cap { round() } else { piece(0.0, 1.0).to_vec() };
            // Clip walking surfaces to the outer curb, including their supports.
            // At a minor street mouth, cut a gap in the main street's edge line.
            // Main-to-main joins already paint asphalt over both casings.
            let (pieces, clipped) = outside_streets(polygon, streets, |s| !s.kind.marked() || s.lanes == Some(1) || (walking && s.casing));
            if clipped {
                for polygon in pieces {
                    self.drape(mesh, &polygon, colour, false, grade.as_ref());
                }
                return;
            }
        }
        // Ground streets are authoritative. A nearby off-centre GPX sample
        // must never slice a hole through a mapped street.
        let joins = strip.joins && !(self.road_ride && (motor || grade.is_some()));
        if strip.cap {
            let round = round();
            return match joins.then(|| (self.route)(strip.a)).flatten() {
                Some(kerb) => self.lay_beside(mesh, &round, strip.a, (0.0, 0.0), strip.half, &kerb, colour, grade.as_ref()),
                None => self.drape(mesh, &round, colour, false, grade.as_ref()),
            };
        }
        if !joins {
            return self.drape(mesh, &piece(0.0, 1.0), colour, false, grade.as_ref());
        }
        // Near the route: in short slices, each cut to fit against the route's own tarmac.
        let length = (strip.b.0 - strip.a.0).hypot(strip.b.1 - strip.a.1).max(1e-9);
        let heading = ((strip.b.0 - strip.a.0) / length, (strip.b.1 - strip.a.1) / length);
        let slices = (length / SLICE).ceil().max(1.0);
        for k in 0..slices as usize {
            let (from, to) = (k as f64 / slices, (k + 1) as f64 / slices);
            let slice = piece(from, to);
            let middle = between(strip.a, strip.b, (from + to) / 2.0);
            match (self.route)(middle) {
                Some(kerb) => {
                    // Where it runs into the route's side it is plain tarmac: the route has the lines.
                    let overlaps = kerb.d - strip.half < kerb.half && (heading.0 * kerb.heading.0 + heading.1 * kerb.heading.1).abs() >= ALONGSIDE;
                    let plain = slice.map(|p| [p[0], p[1], BLANK, BLANK]);
                    let mouth = self.road_ride && kerb.d < kerb.half + strip.half + MOUTH;
                    if strip.casing && (overlaps || mouth) {
                        // No edge line of its own where it merges with the route.
                    } else if marked && (overlaps || mouth) {
                        self.lay_beside(mesh, &plain, middle, heading, strip.half, &kerb, street_colour(strip.kind.colour().map(|v| v.powf(2.2) as f32), strip.appearance), grade.as_ref())
                    } else {
                        self.lay_beside(mesh, &slice, middle, heading, strip.half, &kerb, colour, grade.as_ref())
                    }
                }
                None => self.drape(mesh, &slice, colour, true, grade.as_ref()),
            }
        }
    }

    /// Lays a piece of road that is near the route, leaving out what would lie on the route's own tarmac.
    /// `middle` is the piece's centre and `heading` its direction (zero for a round patch).
    fn lay_beside(&self, mesh: &mut TriMesh, polygon: &[Point], middle: (f64, f64), heading: (f64, f64), half: f64, kerb: &Kerb, colour: [f32; 3], grade: Option<&Grade<'_>>) {
        let edge = kerb.half;
        // A road that runs alongside — a fork, the arc of a roundabout the route follows, the same road
        // mapped a little to one side — stops at the route's edge line. One that meets or crosses it
        // comes a little way onto the tarmac, opening a mouth in the edge line.
        let alongside = (heading.0 * kerb.heading.0 + heading.1 * kerb.heading.1).abs() >= ALONGSIDE;
        let limit = if alongside { edge } else { edge - MOUTH };
        // (A piece centred on the route itself has no side to be on; its neighbours cover what shows of it.)
        if kerb.d < 0.3 || kerb.d + half < limit + 0.3 {
            return;
        }
        // Outward from the route's centre line through the piece.
        let out = ((middle.0 - kerb.foot.0) / kerb.d, (middle.1 - kerb.foot.1) / kerb.d);
        let mut kept = Vec::with_capacity(polygon.len() + 2);
        cut(polygon, |p| (p[0] - kerb.foot.0) * out.0 + (p[1] - kerb.foot.1) * out.1 - limit, &mut kept);
        if kept.len() >= 3 {
            self.drape(mesh, &kept, colour, true, grade);
        }
    }

    /// Follow the profile at original outer edges and close any gap down to the roadbed.
    fn support_edge(&self, mesh: &mut TriMesh, strip: &RoadStrip, a: [f64; 3], b: [f64; 3], ground_a: f64, ground_b: f64) {
        if a[1] - ground_a <= 0.015 && b[1] - ground_b <= 0.015 {
            return;
        }
        let midpoint = ((a[0] + b[0]) * 0.5, (a[2] + b[2]) * 0.5);
        let on_side = |p: [f64; 3], u: (f64, f64), v: (f64, f64)| {
            let (dx, dz) = (v.0 - u.0, v.1 - u.1);
            let area = (p[0] - u.0) * dz - (p[2] - u.1) * dx;
            area.abs() < 1e-6 * dx.hypot(dz)
        };
        let [left_a, right_a, right_b, left_b] = strip.corners;
        let left = on_side(a, left_a, left_b) && on_side(b, left_a, left_b);
        let right = on_side(a, right_a, right_b) && on_side(b, right_a, right_b);
        if !(left || right) || (self.covered_edge)(strip, midpoint) {
            return;
        }
        // A joined fallback ribbon occupies this edge; a vertical face would cut across it.
        if (self.route)(midpoint).is_some_and(|kerb| kerb.d < kerb.half + 0.3) {
            return;
        }
        // A low kerb meets a graded verge. At each end follow the actual
        // mitre outward so successive pieces share the same toe on a bend.
        let (start, end) = if left { (left_a, left_b) } else { (right_a, right_b) };
        let toe = |p: [f64; 3], ground: f64| {
            let width = ((p[1] - ground - 0.08) * 2.0).clamp(0.0, 3.0);
            let t = ((p[0] - start.0).hypot(p[2] - start.1) / (end.0 - start.0).hypot(end.1 - start.1).max(1e-6)).clamp(0.0, 1.0);
            let centre = (strip.a.0 + (strip.b.0 - strip.a.0) * t, strip.a.1 + (strip.b.1 - strip.a.1) * t);
            let scale = width / (p[0] - centre.0).hypot(p[2] - centre.1).max(1e-6);
            let (x, z) = (p[0] + (p[0] - centre.0) * scale, p[2] + (p[2] - centre.1) * scale);
            if width > 0. && (self.covered_edge)(strip, (x, z)) {
                if let Some([tx, ty, tz]) = (self.verge_limit)(strip, (p[0], p[2]), (x, z)) {
                    return [tx, ty.min(p[1] - super::height::SHOULDER_DROP), tz];
                }
                return [p[0], ground.min(p[1]), p[2]];
            }
            if width <= 0.0 {
                return [p[0], ground.min(p[1]), p[2]];
            }
            let y = super::on_mesh(self.h, self.pad, (x - self.x0) / self.cell + self.m as f64, (z - self.z0) / self.cell + self.m as f64);
            [x, (y - 0.08).min(p[1] - 0.08), z]
        };
        let low_a = toe(a, ground_a);
        let low_b = toe(b, ground_b);
        let outward = [midpoint.0 - (strip.a.0 + strip.b.0) * 0.5, 1.0, midpoint.1 - (strip.a.1 + strip.b.1) * 0.5];
        let colour = if low_a[0] != a[0] || low_a[2] != a[2] || low_b[0] != b[0] || low_b[2] != b[2] { [0.15, 0.23, 0.05] } else { ROADBED };
        let uv = [[BLANK as f32, 0.0]; 3];
        mesh.triangle([a, b, low_a], outward, [colour; 3], uv);
        mesh.triangle([b, low_b, low_a], outward, [colour; 3], uv);
    }

    pub(super) fn lay_apron(&self, mesh: &mut TriMesh, triangle: [(f64, f64); 3], kind: super::RoadKind) {
        self.drape(mesh, &triangle.map(|(x, z)| [x, z, BLANK, 0.]), kind.colour().map(|v| v.powf(2.2) as f32), false, None);
    }

    /// Lays a convex piece of road, cut along the terrain's triangles.
    fn drape(&self, mesh: &mut TriMesh, polygon: &[Point], colour: [f32; 3], shaped: bool, grade: Option<&Grade<'_>>) {
        // In cells from the chunk's corner.
        let quad: Vec<Point> = polygon.iter().map(|p| [(p[0] - self.x0) / self.cell, (p[1] - self.z0) / self.cell, p[2], p[3]]).collect();
        let span = |c: usize| {
            let (lo, hi) = quad.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p[c]), hi.max(p[c])));
            (lo.floor().max(0.0) as usize, (hi.floor() as isize).min(CELLS as isize - 1))
        };
        let ((i0, i1), (j0, j1)) = (span(0), span(1));
        let row = CELLS + 1;
        let (mut work, mut next) = (Vec::with_capacity(12), Vec::with_capacity(12));
        let mut vertices = Vec::with_capacity(12);
        for j in j0 as isize..=j1 {
            for i in i0 as isize..=i1 {
                let (i, j) = (i as usize, j as usize);
                let (fi, fj) = (i as f64, j as f64);
                let at = |di: usize, dj: usize| (j + dj + self.m) * self.pad + i + di + self.m;
                // The cell's two triangles, as the renderer splits it: by which side of the diagonal u + v = 1.
                for lower in [true, false] {
                    let corners = if lower { [at(0, 0), at(1, 0), at(0, 1)] } else { [at(1, 1), at(0, 1), at(1, 0)] };
                    // A profiled paved way can pass between three wet lattice
                    // points. Its actual footprint is already cut out of the water.
                    if corners.iter().any(|&c| self.trench[c]) || (grade.is_none() && corners.iter().all(|&c| self.wet[c])) {
                        continue;
                    }
                    let sign = if lower { 1.0 } else { -1.0 };
                    cut(&quad, |p| p[0] - fi, &mut work);
                    cut(&work, |p| fi + 1.0 - p[0], &mut next);
                    cut(&next, |p| p[1] - fj, &mut work);
                    cut(&work, |p| fj + 1.0 - p[1], &mut next);
                    cut(&next, |p| sign * (1.0 - (p[0] - fi) - (p[1] - fj)), &mut work);
                    if work.len() < 3 {
                        continue;
                    }
                    let h = corners.map(|c| self.h[c]);
                    let vertex = |p: &Point| {
                        let (u, v) = (p[0] - fi, p[1] - fj);
                        let y = if lower { h[0] + (h[1] - h[0]) * u + (h[2] - h[0]) * v } else { h[0] + (h[1] - h[0]) * (1.0 - u) + (h[2] - h[0]) * (1.0 - v) };
                        // Shaded like the ground it lies on.
                        let n = |di: usize, dj: usize, c: usize| self.normals[((j + dj) * row + i + di) * 3 + c] as f64;
                        let terrain_normal = [0, 1, 2].map(|c| (n(0, 0, c) * (1.0 - u) + n(1, 0, c) * u) * (1.0 - v) + (n(0, 1, c) * (1.0 - u) + n(1, 1, c) * u) * v);
                        let (x, z) = (self.x0 + p[0] * self.cell, self.z0 + p[1] * self.cell);
                        let pavement = grade.and_then(|g| (self.profile)(g.strip, (x, z)).filter(|height| height.is_finite()).map(|y| (y, g.normal)));
                        let terrain_y = y;
                        let (mut y, normal) = pavement.unwrap_or((terrain_y + LIFT, terrain_normal));
                        // At a junction the road climbs off the verge to meet the route's tarmac, a touch proud of it.
                        if let Some(kerb) = shaped.then(|| (self.route)((x, z))).flatten() {
                            let edge = kerb.half;
                            let correction = kerb.level + ROAD_LIFT + 0.03 - y;
                            let correction = if self.road_ride { correction } else { correction.max(0.0) };
                            y += correction * (1.0 - smoothstep(edge + 0.3, edge + RAMP, kerb.d));
                        }
                        ([x, y, z], normal, [p[2] as f32, p[3] as f32], terrain_y)
                    };
                    vertices.clear();
                    vertices.extend(work.iter().map(vertex));
                    let mut visible = false;
                    for k in 1..work.len() - 1 {
                        let (a, b, c) = (&work[0], &work[k], &work[k + 1]);
                        // Wound to face upward.
                        let turn = (b[1] - a[1]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[1] - a[1]);
                        if turn.abs() < 1e-9 {
                            continue;
                        }
                        visible = true;
                        for i in if turn > 0.0 { [0, k, k + 1] } else { [0, k + 1, k] } {
                            let (position, normal, uv, _) = vertices[i];
                            mesh.vertex(position, normal, colour, uv);
                        }
                    }
                    if let Some(g) = grade.filter(|g| g.support && visible) {
                        for i in 0..vertices.len() {
                            let (a, _, _, ground_a) = vertices[i];
                            let (b, _, _, ground_b) = vertices[(i + 1) % vertices.len()];
                            self.support_edge(mesh, g.strip, a, b, ground_a, ground_b);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_driveway_material_applies_only_to_the_existing_strip() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::{parse_ways, Road, RoadKind, Scenery, Surface, World};
        use serde_json::json;
        use std::sync::Arc;
        let start = RawPoint { lat: 45., lon: 7., ele: Some(100.) };
        let route = Arc::new(build_route("driveway", &[start, RawPoint { lat: 45.006, ..start }]).unwrap());
        let line = [(30., 20.), (30., 80.), (85., 80.)].map(|(x, z)| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        });
        let geometry = line.map(|[lat, lon]| json!({"lat":lat,"lon":lon}));
        let draw = |material, mapped| {
            let ways = parse_ways(&json!({"elements":[{"geometry":geometry,"tags":{"highway":"service","service":"driveway","surface":material}}]}).to_string()).unwrap();
            let road = Road { kind: RoadKind::Service, line: line.to_vec(), oneway: false, bicycle: None };
            let scene = Scenery { ways, roads: if mapped { vec![road] } else { vec![] }, ..Default::default() };
            World::with_map_course(route.clone(), None, 0., Some(&scene), &[], true).chunk(0, 0).roads
        };
        let plain = draw("unknown", true);
        let gravel = draw("gravel", true);
        assert!(!plain.positions.is_empty());
        assert_eq!(plain.positions, gravel.positions);
        assert_ne!(plain.colors, gravel.colors);
        let panel = PAINT_PANELS as u8 + Surface::Gravel as u8;
        // The vertical roadbed edge keeps its own material. All upward-facing
        // pavement, including the round patch at the bend, must be gravel.
        let mut corner = false;
        for ((pos, normal), uv) in gravel.positions.chunks_exact(3).zip(gravel.normals.chunks_exact(3)).zip(gravel.uvs.chunks_exact(2)) {
            if normal[1] > 0.5 {
                corner |= pos[0] < 29.9 && pos[2] > 80.1;
                assert_eq!((uv[0] * WAY_PANELS as f32) as u8, panel, "pavement at {pos:?}");
            }
        }
        assert!(corner);
        assert!(draw("gravel", false).positions.is_empty());
    }

    #[test]
    fn compacted_road_matches_the_ride_and_never_tints_a_parallel_street() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::{parse_ways, Road, RoadKind, Scenery, Surface, World, ROAD_ON_MAP};
        use serde_json::json;
        use std::sync::Arc;
        let points = [45., 45.006].map(|lat| RawPoint { lat, lon: 7., ele: Some(100.) });
        let route = Arc::new(build_route("material transition", &points).unwrap());
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let way = |a, b, surface| {
            let geometry = [geo(0., a), geo(0., b)].map(|[lat, lon]| json!({"lat":lat,"lon":lon}));
            json!({"geometry":geometry,"tags":{"highway":"unclassified","surface":surface}})
        };
        let draw = |material| {
            let ways = parse_ways(&json!({"elements":[way(-200.,0.,"asphalt"),way(0.,300.,material)]}).to_string()).unwrap();
            let roads = [0., 9.].map(|x| Road { kind: RoadKind::Minor, oneway: false, bicycle: None, line: vec![geo(x, -200.), geo(x, 0.), geo(x, 300.)] }).to_vec();
            World::with_map_course(route.clone(), None, 0., Some(&Scenery { ways, roads, ..Default::default() }), &[], true)
        };
        let compacted = draw("compacted");
        let look = compacted.road().looks;
        let at = |z: f64| route.z.iter().position(|v| (*v - z).abs() < 3.).unwrap();
        assert_eq!(compacted.scene.surfaces[at(100.)], Surface::Gravel);
        assert_eq!(compacted.scene.surfaces[at(-100.)], Surface::Asphalt);
        assert_eq!(look[at(100.)], ROAD_ON_MAP);
        let mesh = compacted.chunk(0, 0).roads;
        let plain = draw("asphalt").chunk(0, 0).roads;
        assert_eq!(mesh.positions, plain.positions);
        assert_eq!(mesh.normals, plain.normals);
        let span = panel_span(PAINT_PANELS + f64::from(Surface::Gravel as u8));
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for ((pos, normal), uv) in mesh.positions.chunks_exact(3).zip(mesh.normals.chunks_exact(3)).zip(mesh.uvs.chunks_exact(2)) {
            if normal[1] < 0.5 || pos[2] < 30. {
                continue;
            }
            if pos[0] < 5. {
                assert!((span.0 - 1e-6..=span.1 + 1e-6).contains(&f64::from(uv[0])));
                min_v = min_v.min(uv[1]);
                max_v = max_v.max(uv[1]);
            } else {
                assert_eq!(uv[0], BLANK as f32);
            }
        }
        assert!(max_v - min_v > 10.);
        let next = compacted.chunk(0, 1).roads;
        let seam = |mesh: &TriMesh| {
            mesh.positions.chunks_exact(3).zip(mesh.uvs.chunks_exact(2)).filter(|(p, uv)| p[0] < 5. && (p[2] - 240.).abs() < 0.001 && uv[0] > 0.5).map(|(_, uv)| uv[1]).next().unwrap()
        };
        assert!((seam(&mesh) - seam(&next)).abs() < 0.0001);
    }

    #[test]
    fn surveyed_lighting_only_changes_the_colour_of_the_existing_street() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::{parse_ways, Road, Scene, Scenery};
        use serde_json::json;
        let start = RawPoint { lat: 45., lon: 7., ele: Some(100.) };
        let route = build_route("street lighting", &[start, RawPoint { lat: 45.004, ..start }]).unwrap();
        let at = |z| {
            let (lat, lon) = route.to_lat_lon(30., z);
            [lat, lon]
        };
        let line = [at(20.), at(80.)];
        let geometry = line.map(|[lat, lon]| json!({"lat":lat,"lon":lon}));
        let street = |lit| {
            let ways = parse_ways(&json!({"elements":[{"geometry":geometry,"tags":{"highway":"residential","lit":lit}}]}).to_string()).unwrap();
            let kind = super::super::mvt::road_kind("residential", false, false).unwrap();
            let roads = vec![Road { kind, line: line.to_vec(), oneway: false, bicycle: None }];
            let sc = Scene::for_course(&route, &Scenery { ways, roads, ..Default::default() }, true);
            let strip = sc.road_strips.iter().find(|s| !s.cap && !s.casing).unwrap();
            let shape = sc.road_strips.iter().map(|s| s.corners).collect::<Vec<_>>();
            (shape, street_colour([0.5; 3], strip.appearance))
        };
        let (geometry, neutral) = street("unknown");
        assert_eq!(neutral, [0.5; 3]);
        let (lit, bright) = street("yes");
        let (unlit, dark) = street("no");
        assert_eq!(geometry, lit);
        assert_eq!(geometry, unlit);
        assert_eq!(street("24/7").1, bright);
        assert!(dark[0] < neutral[0] && bright[0] > neutral[0] && bright[0] < 0.6);
    }

    #[test]
    fn paint_bands_distinguish_mapped_lanes_and_legacy_roads() {
        assert_eq!(lane_panel(None), None);
        assert_eq!(lane_panel(Some(1)), None);
        assert_eq!(lane_panel(Some(2)), Some((136.0 / 1664.0, 248.0 / 1664.0)));
        assert_eq!(lane_panel(Some(3)), Some((264.0 / 1664.0, 376.0 / 1664.0)));
        assert_eq!(lane_panel(Some(8)), Some((904.0 / 1664.0, 1016.0 / 1664.0)));
        assert_eq!(lane_panel(Some(9)), None);
    }

    #[test]
    fn tram_tracks_keep_gauge_across_paving_and_segregated_ballast() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::{Road, RoadKind, Scenery, World};
        use std::sync::Arc;
        let points = [45., 45.006].map(|lat| RawPoint { lat, lon: 7., ele: Some(100.) });
        let route = Arc::new(build_route("tram", &points).unwrap());
        let way = |kind, a: (f64, f64), b: (f64, f64)| Road {
            kind,
            oneway: true,
            bicycle: None,
            line: [a, b]
                .map(|(x, z)| {
                    let (lat, lon) = route.to_lat_lon(x, z);
                    [lat, lon]
                })
                .to_vec(),
        };
        let scenery = Scenery {
            roads: vec![
                way(RoadKind::Main, (40., 0.), (40., 160.)),
                way(RoadKind::Main, (52., 160.), (52., 0.)),
                way(RoadKind::Tram, (44.3, 0.), (44.3, 160.)),
                way(RoadKind::Tram, (47.7, 160.), (47.7, 0.)),
                way(RoadKind::Tram, (60., 0.), (60., 160.)),
                way(RoadKind::Minor, (30., 80.), (75., 80.)),
            ],
            ways: [40., 52.]
                .into_iter()
                .map(|x| {
                    let (a, b) = (route.to_lat_lon(x, 0.), route.to_lat_lon(x, 160.));
                    let reply = serde_json::json!({"elements":[{"tags":{"highway":"secondary","oneway":"yes","lanes":"1"},"geometry":[{"lat":a.0,"lon":a.1},{"lat":b.0,"lon":b.1}]}]});
                    super::super::parse_ways(&reply.to_string()).unwrap().remove(0)
                })
                .collect(),
            ..Default::default()
        };
        let mut world = World::with_map_course(route, None, 0., Some(&scenery), &[], true);
        let cross = world.scene.roads_in(0, 0).find(|s| s.kind == RoadKind::Minor).unwrap();
        world.road_profiles[cross.profile_segment.unwrap().0].fill(101.);
        let mesh = world.chunk(0, 0).roads;
        let steel = STEEL.map(|c| c.powf(2.2) as f32);
        let ballast = RoadKind::Tram.colour().map(|c| c.powf(2.2) as f32);
        let asphalt = RoadKind::Main.colour().map(|c| c.powf(2.2) as f32);
        let mut on_street = [false; 2];
        let mut paved_gap = false;
        let mut reserved = false;
        for (p, colour) in mesh.positions.chunks_exact(3).zip(mesh.colors.chunks_exact(3)) {
            if colour == ballast {
                assert!(p[0] > 58. && (p[2] - 80.).abs() >= 2.99, "ballast overlaps asphalt at {p:?}");
                reserved = true;
            }
            if colour == asphalt && (p[0] - 46.).abs() < 1.0 && p[2] < 70. {
                paved_gap = true;
            }
            if colour == steel && (p[0] - 60.).abs() < 1. && (p[2] - 80.).abs() < 0.1 {
                assert!((p[1] - 101.085).abs() < 0.01);
                on_street[usize::from(p[0] > 60.)] = true;
                let half_gauge = super::super::scenery::GAUGE as f32 / 2.;
                assert!(((p[0] - 60.).abs() - half_gauge).abs() <= 0.081);
            }
        }
        assert!(paved_gap && reserved && on_street == [true, true]);
    }

    #[test]
    fn profiled_strip_keeps_its_grade_and_only_supports_exposed_edges() {
        let strip = RoadStrip {
            a: (6.0, 7.0),
            b: (6.0, 27.0),
            corners: [(3.0, 7.0), (9.0, 7.0), (9.0, 27.0), (3.0, 27.0)],
            along: (0.0, 20.0),
            half: 3.0,
            kind: super::super::scenery::RoadKind::Minor,
            steel: false,
            joins: false,
            oneway: false,
            lanes: Some(1),
            appearance: Default::default(),
            profile_segment: Some((0, 0)),
            casing: false,
            cap: false,
        };
        let row = CELLS + 1;
        let terrain: Vec<_> = (0..row * row).map(|i| if (i / row) % 2 == 0 { 98.0 } else { 96.0 }).collect();
        let normals = [0.0, 1.0, 0.0].repeat(row * row);
        let dry = vec![false; row * row];
        let grade = |_: &RoadStrip, (_, z)| Some(100.0 + 0.025 * z);
        let ground = Ground {
            x0: 0.0,
            z0: 0.0,
            cell: 10.0,
            m: 0,
            pad: row,
            h: &terrain,
            normals: &normals,
            wet: &dry,
            trench: &dry,
            route: &|_| None,
            profile: &grade,
            on_apron: &|_| false,
            verge_limit: &|_, _, _| None,
            covered_edge: &|_, (x, _)| x < 6.0,
            road_ride: true,
            left_traffic: false,
            rider_near: &|_| false,
        };
        let mut mesh = TriMesh::default();
        ground.lay(&mut mesh, &strip, &[]);
        let (mut paved, mut support) = (0, 0);
        for (point, normal) in mesh.positions.chunks_exact(3).zip(mesh.normals.chunks_exact(3)) {
            if normal[1] > 0.99 {
                paved += 1;
                assert!((point[1] - (100.0 + 0.025 * point[2])).abs() < 1e-4);
                assert!((normal[2] + 0.025).abs() < 1e-4);
            } else {
                support += 1;
                assert!((9.0..=12.0).contains(&point[0]), "verge crossed a hidden edge: {point:?}");
            }
        }
        assert!(paved > 0 && support > 0);
        assert!(mesh.positions.chunks_exact(3).any(|p| p[0] > 11.9 && p[1] < 98.1));

        // A footway crossing the same street is clipped up to both kerbs,
        // including its vertical support. Only marked crossings add paint.
        let path = RoadStrip {
            a: (1.0, 15.0),
            b: (12.0, 15.0),
            corners: [(1.0, 14.0), (1.0, 16.0), (12.0, 16.0), (12.0, 14.0)],
            half: 1.0,
            kind: super::super::RoadKind::Footway,
            profile_segment: Some((1, 0)),
            ..strip
        };
        let mut unmarked = TriMesh::default();
        ground.lay_network(&mut unmarked, [&path, &strip].into_iter(), &[], &RoadMarks::default());
        let path_vertices = unmarked.positions.len() - mesh.positions.len();
        assert!(path_vertices > 0);
        for triangle in unmarked.positions[..path_vertices].chunks_exact(9) {
            assert!(triangle.chunks_exact(3).all(|p| p[0] <= 3.0) || triangle.chunks_exact(3).all(|p| p[0] >= 9.0));
        }

        // A segregated cycle path has two different materials, both
        // terminating at the same kerb without raising the cycle surface.
        let tags = serde_json::json!({"highway":"footway","segregated":"yes","cycleway:surface":"asphalt","footway:surface":"paving_stones"});
        let data = serde_json::json!({"elements":[{"tags":tags,"geometry":[{"lat":42.,"lon":3.},{"lat":42.001,"lon":3.}]}]});
        let appearance = super::super::parse_ways(&data.to_string()).unwrap()[0].street.unwrap().appearance;
        let divided = RoadStrip { appearance, ..path };
        let mut coloured = TriMesh::default();
        ground.lay_network(&mut coloured, [&divided, &strip].into_iter(), &[], &RoadMarks::default());
        for colour in [[0.30f64, 0.31, 0.33], [0.62, 0.58, 0.53]] {
            let expected = colour.map(|x| x.powf(2.2) as f32);
            let mut found = false;
            for (p, c) in coloured.positions.chunks_exact(3).zip(coloured.colors.chunks_exact(3)) {
                if c == expected {
                    assert!(p[0] <= 3. || p[0] >= 9.);
                    assert!((p[1] - (100. + 0.025 * p[2])).abs() < 1e-4);
                    found = true;
                }
            }
            assert!(found);
        }

        let mut marked = TriMesh::default();
        ground.lay_network(&mut marked, [&path, &strip].into_iter(), &[vec![path.a, (6.0, 15.0), path.b]], &RoadMarks::default());
        let paint = &marked.positions[unmarked.positions.len()..];
        assert!(!paint.is_empty());
        for point in paint.chunks_exact(3) {
            assert!((3.0..=9.0).contains(&point[0]));
            assert!((point[1] - (100.0 + 0.025 * point[2])).abs() < 1e-4);
        }
    }
}
