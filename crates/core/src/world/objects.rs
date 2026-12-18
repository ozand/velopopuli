//! Mapped vegetation and small street fixtures. Placement is resolved once per
//! route. Rendering visits only a chunk's own objects and samples its final ground.
use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::{
    height::hash2,
    scenery::{nearest_on_segment, to_segment},
    surface::Element,
    trees, Scene, TriMesh, CHUNK, TREE_FLOATS,
};
use crate::gpx::Route;

type Point = (f64, f64);
type Cell = (i32, i32);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Kind {
    Tree,
    Lamp,
    Sign,
    Stop,
    Yield,
    Signal,
    Transit,
    Shelter,
    TramPosition,
    NoEntry,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Fixture {
    shelter: bool,
    bench: bool,
    tram: bool,
    speed: Option<u8>,
}

impl Fixture {
    fn empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreetObject {
    kind: Kind,
    line: Vec<[f64; 2]>,
    height: Option<f64>,
    crown: Option<f64>,
    species: Option<u8>,
    spacing: Option<f64>,
    direction: Option<f64>,
    #[serde(default, skip_serializing_if = "Fixture::empty")]
    fixture: Fixture,
}

impl StreetObject {
    /// Overlapping Overpass stretches can return the same node or tree row.
    pub fn key(&self) -> (u8, i32, i32, i32, i32) {
        let q = |v: f64| (v * 1e7).round() as i32;
        let [a, b] = self.line.first().copied().unwrap_or_default();
        let [c, d] = self.line.last().copied().unwrap_or_default();
        (self.kind as u8, q(a), q(b), q(c), q(d))
    }
}

pub(super) fn parse(e: &Element) -> Option<StreetObject> {
    let tag = |key| e.tags.get(key).map(String::as_str);
    let row = tag("natural") == Some("tree_row");
    let kind = match (tag("natural"), tag("highway")) {
        (Some("tree" | "tree_row"), _) => Kind::Tree,
        (_, Some("street_lamp")) => Kind::Lamp,
        (_, Some("stop")) => Kind::Stop,
        (_, Some("give_way")) => Kind::Yield,
        (_, Some("traffic_signals")) => Kind::Signal,
        (_, Some("bus_stop")) => Kind::Transit,
        _ if tag("railway") == Some("tram_stop") && tag("public_transport") == Some("stop_position") => Kind::TramPosition,
        _ if tag("railway") == Some("tram_stop") || tag("public_transport") == Some("platform") => Kind::Transit,
        _ if tag("amenity") == Some("shelter") && tag("shelter_type") == Some("public_transport") => Kind::Shelter,
        _ if tag("traffic_sign") == Some("stop") => Kind::Stop,
        _ if tag("traffic_sign") == Some("give_way") => Kind::Yield,
        _ if tag("traffic_sign") == Some("no_entry") => Kind::NoEntry,
        _ if tag("traffic_sign").is_some_and(|s| !matches!(s, "no" | "none" | "")) => Kind::Sign,
        _ => return None,
    };
    let line = if row && e.geometry.len() >= 2 {
        e.geometry.iter().map(|p| [p.lat, p.lon]).collect()
    } else if !row {
        vec![[e.lat?, e.lon?]]
    } else {
        return None;
    };
    if line.iter().any(|[lat, lon]| lat.abs() > 90. || lon.abs() > 180.) {
        return None;
    }
    let metres = |name| tag(name)?.trim().trim_end_matches('m').trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite() && *n > 0.);
    let species = match tag("genus").or_else(|| tag("species")).and_then(|v| v.split_whitespace().next()) {
        Some("Betula") => Some(trees::BIRCH),
        Some("Pinus") => Some(trees::PINE),
        Some("Populus" | "Cupressus") => Some(trees::COLUMN),
        _ => match tag("leaf_type") {
            Some("needleleaved") => Some(trees::SPRUCE),
            Some("broadleaved") => Some(trees::BROADLEAF),
            _ => None,
        },
    };
    Some(StreetObject {
        kind,
        line,
        height: metres("height"),
        crown: metres("diameter_crown").or_else(|| metres("crown:diameter")),
        species,
        spacing: metres("spacing"),
        fixture: Fixture {
            shelter: kind == Kind::Shelter || (kind == Kind::Transit && tag("shelter") == Some("yes")),
            bench: matches!(kind, Kind::Transit | Kind::Shelter) && tag("bench") == Some("yes"),
            tram: tag("tram") == Some("yes") || tag("railway") == Some("tram_stop"),
            speed: if kind == Kind::Sign && tag("traffic_sign") == Some("maxspeed") {
                tag("maxspeed").and_then(|s| s.strip_suffix(" mph").unwrap_or(s).trim().parse().ok()).filter(|&v| v > 0)
            } else {
                None
            },
        },
        direction: tag("direction").and_then(|d| d.parse::<f64>().ok()).filter(|v| v.is_finite()),
    })
}

fn cell((x, z): Point, size: f64) -> Cell {
    ((x / size).floor() as i32, (z / size).floor() as i32)
}

#[derive(Default)]
pub(super) struct Objects {
    chunks: HashMap<Cell, Vec<Placed>>,
    occupied: HashMap<Cell, Vec<Point>>,
}
struct Placed {
    at: Point,
    kind: Kind,
    axis: Point,
    fixture: Fixture,
    height: Option<f64>,
    crown: Option<f64>,
    species: Option<u8>,
}

impl Objects {
    pub(super) fn reserve(&mut self, p: Point) {
        self.occupied.entry(cell(p, 4.)).or_default().push(p);
    }

    pub(super) fn trees_in(&self, chunk: Cell) -> impl Iterator<Item = Point> + '_ {
        self.chunks.get(&chunk).into_iter().flatten().filter(|o| o.kind == Kind::Tree).map(|o| o.at)
    }

    pub(super) fn near(&self, at: Point, radius: f64) -> bool {
        if self.occupied.is_empty() {
            return false;
        }
        let (x, z) = cell(at, 4.);
        (x - 1..=x + 1).any(|i| (z - 1..=z + 1).any(|j| self.occupied.get(&(i, j)).is_some_and(|spots| spots.iter().any(|p| (p.0 - at.0).hypot(p.1 - at.1) < radius))))
    }

    pub(super) fn prepare(scene: &Scene, route: &Route, objects: &[StreetObject]) -> Self {
        let mut out = Self::default();
        // An individually surveyed tree takes precedence over interpolated row members.
        // Resolve platforms before rail stop positions and separately tagged canopies.
        let secondary = |o: &StreetObject| matches!(o.kind, Kind::Shelter | Kind::TramPosition);
        let points = || objects.iter().filter(|o| o.line.len() == 1);
        for o in points().filter(|o| !secondary(o)).chain(points().filter(|o| secondary(o))).chain(objects.iter().filter(|o| o.line.len() > 1)) {
            let local = |[lat, lon]: [f64; 2]| route.to_local(lat, lon);
            let Some(&first) = o.line.first() else { continue };
            if o.line.len() == 1 {
                out.place(scene, route, o, local(first));
                continue;
            }
            // Carry unused spacing around bends instead of restarting at each vertex.
            let step = o.spacing.unwrap_or(8.).clamp(2., 40.);
            let mut next = 0.;
            for pair in o.line.windows(2) {
                let (a, b) = (local(pair[0]), local(pair[1]));
                let (dx, dz) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dz);
                if len <= 0. || len > 5000. {
                    continue;
                }
                while next <= len {
                    out.place(scene, route, o, (a.0 + dx * next / len, a.1 + dz * next / len));
                    next += step;
                }
                next -= len;
            }
        }
        out
    }

    fn place(&mut self, scene: &Scene, route: &Route, o: &StreetObject, at: Point) {
        if matches!(o.kind, Kind::TramPosition | Kind::Shelter) {
            let (x, z) = cell(at, CHUNK);
            let duplicate = (x - 1..=x + 1).any(|i| {
                (z - 1..=z + 1).any(|j| {
                    self.chunks.get(&(i, j)).into_iter().flatten().any(|other| {
                        if other.kind != Kind::Transit {
                            return false;
                        }
                        let dist = (at.0 - other.at.0).hypot(at.1 - other.at.1);
                        if o.kind == Kind::TramPosition {
                            other.fixture.tram && dist < 24.
                        } else {
                            other.fixture.shelter && dist < 6.
                        }
                    })
                })
            });
            if duplicate {
                return;
            }
        }
        let clearance = match o.kind {
            Kind::Tree => 0.55,
            Kind::Shelter => 1.7,
            Kind::Transit if o.fixture.shelter => 1.7,
            Kind::Transit if o.fixture.bench => 1.35,
            _ => 0.35,
        };
        let blocked = |p: Point| {
            let (x, z) = cell(p, CHUNK);
            scene.beside_route(route, p).is_some_and(|k| k.d < k.half + clearance)
                || scene.roads_in(x, z).any(|s| to_segment(p, s.a, s.b) < s.half + clearance || super::pavement::contains(&s.corners, p))
        };
        let mut pos = at;
        let mut axis = (1., 0.);
        if o.kind != Kind::Tree {
            // A stop or signal node on the centre line describes the traffic
            // control point. Its pole belongs just outside the carriageway.
            let (cx, cz) = cell(at, CHUNK);
            let mut nearest = scene.beside_route(route, at).map(|k| (k.d, k.foot, k.heading, k.half));
            for s in scene.roads_in(cx, cz).filter(|s| !s.cap && !s.casing && !s.steel) {
                let d = to_segment(at, s.a, s.b);
                if nearest.is_some_and(|n| n.0 <= d) {
                    continue;
                }
                let (dx, dz) = (s.b.0 - s.a.0, s.b.1 - s.a.1);
                let len = dx.hypot(dz);
                if len > 0.01 {
                    nearest = Some((d, nearest_on_segment(at, s.a, s.b), (dx / len, dz / len), s.half));
                }
            }
            if let Some((_, foot, heading, half)) = nearest {
                axis = (-heading.1, heading.0);
                if (at.0 - foot.0) * axis.0 + (at.1 - foot.1) * axis.1 < 0. {
                    axis = (-axis.0, -axis.1);
                }
                if blocked(pos) {
                    let offset = half + clearance + 0.35;
                    pos = (foot.0 + axis.0 * offset, foot.1 + axis.1 * offset);
                }
                if matches!(o.kind, Kind::Transit | Kind::TramPosition | Kind::Shelter) {
                    // Local +z is the rear wall, away from the carriageway.
                    axis = (axis.1, -axis.0);
                }
            }
            if let Some(angle) = o.direction {
                let (sin, cos) = angle.to_radians().sin_cos();
                axis = (cos, sin);
            }
        }
        if blocked(pos) || self.near(pos, if o.line.len() > 1 { 2. } else { 0.8 }) {
            return;
        }
        let list = self.chunks.entry(cell(pos, CHUNK)).or_default();
        if list.len() >= 1024 {
            return;
        }
        list.push(Placed { at: pos, axis, kind: o.kind, fixture: o.fixture, height: o.height, crown: o.crown, species: o.species });
        self.reserve(pos);
    }

    pub(super) fn render(&self, chunk: Cell, ground: impl Fn(Point) -> Option<f64>, mesh: &mut TriMesh, planted: &mut Vec<(u8, [f32; TREE_FLOATS])>) {
        let Some(list) = self.chunks.get(&chunk) else { return };
        for item in list {
            let Some(y) = ground(item.at) else { continue };
            let (x, z) = item.at;
            if item.kind == Kind::Tree {
                let kind = item.species.filter(|&k| (k as usize) < trees::KINDS).unwrap_or(trees::BROADLEAF);
                static SIZES: OnceLock<[[f64; 3]; trees::KINDS]> = OnceLock::new();
                let [radius, _, top] = SIZES.get_or_init(|| std::array::from_fn(|i| trees::sprite_frame(i as u8)))[kind as usize];
                let r = hash2((x * 10.) as i32, (z * 10.) as i32);
                let h = item.height.map_or(0.85 + r * 0.3, |h| h.clamp(1., 60.) / top);
                let w = item.crown.map_or(h.clamp(0.45, 1.8), |d| d.clamp(0.5, 30.) / (2. * radius));
                planted.push((kind, [x as f32, (y - 0.1) as f32, z as f32, (r * std::f64::consts::TAU) as f32, w as f32, h as f32, kind as f32, (0.9 + r * 0.2) as f32]));
            } else {
                item.draw(mesh, y, &ground);
            }
        }
    }
}

impl Placed {
    fn draw(&self, mesh: &mut TriMesh, y: f64, ground: &impl Fn(Point) -> Option<f64>) {
        let (u, v) = self.axis;
        let point = |x: f64, h: f64, z: f64| [self.at.0 + u * x - v * z, y + h, self.at.1 + v * x + u * z];
        let mut block = |x: f64, h: f64, z: f64, w: f64, t: f64, d: f64, colour: [f32; 3]| {
            let ring = [(-w, -d), (w, -d), (w, d), (-w, d)].map(|(a, b)| (x + a * 0.5, z + b * 0.5));
            let base = ring.map(|(a, b)| point(a, h, b));
            let top = ring.map(|(a, b)| point(a, h + t, b));
            mesh.quad(top, [0., 1., 0.], [colour; 4]);
            mesh.quad(base, [0., -1., 0.], [colour; 4]);
            for i in 0..4 {
                let j = (i + 1) % 4;
                let (dx, dz) = (base[j][0] - base[i][0], base[j][2] - base[i][2]);
                mesh.quad([base[i], base[j], top[j], top[i]], [dz, 0., -dx], [colour; 4]);
            }
        };
        let steel = [0.23, 0.25, 0.27];
        let blue = [0.015, 0.13, 0.54];
        let white = [0.91, 0.93, 0.90];
        let red = [0.78, 0.022, 0.018];
        let h = match self.kind {
            Kind::Tree => return,
            Kind::Lamp => self.height.unwrap_or(7.).clamp(2., 20.),
            Kind::Signal => 3.6,
            _ => 2.65,
        };
        let shelter = self.kind == Kind::Shelter || self.fixture.shelter;
        let transit = matches!(self.kind, Kind::Transit | Kind::TramPosition);
        // Keep a platform marker when a canopy would straddle water, a wall
        // or a steep bank. Each foot reaches its own terrain sample.
        let mut sheltered = false;
        if shelter {
            let feet = [(-1.27, -0.55), (1.27, -0.55), (1.27, 0.55), (-1.27, 0.55)];
            let grades = feet.map(|(x, z)| {
                let p = point(x, 0., z);
                ground((p[0], p[2])).map(|height| height - y)
            });
            if grades.iter().all(|d| d.is_some_and(|v| v.abs() <= 0.4)) {
                sheltered = true;
                for ((x, z), dy) in feet.into_iter().zip(grades) {
                    let base = dy.unwrap() - 0.12;
                    block(x, base, z, 0.085, h - base, 0.085, steel);
                }
                block(0., h, 0., 3., 0.14, 1.5, blue);
                block(0., h - 0.09, -0.69, 2.95, 0.09, 0.1, white);
                block(0., 0.76, 0.55, 2.54, 0.075, 0.06, steel);
            }
        }
        let mut bench = false;
        if self.fixture.bench && (!shelter || sheltered) {
            let feet = [-0.65, 0.65];
            let grades = feet.map(|x| {
                let p = point(x, 0., 0.24);
                ground((p[0], p[2])).map(|height| height - y)
            });
            if grades.iter().all(|d| d.is_some_and(|v| v.abs() <= 0.3)) {
                bench = true;
                for (x, dy) in feet.into_iter().zip(grades) {
                    let base = dy.unwrap() - 0.12;
                    block(x, base, 0.24, 0.08, 0.48 - base, 0.30, steel);
                }
                block(0., 0.48, 0.24, 1.85, 0.09, 0.43, [0.38, 0.19, 0.075]);
            }
        }
        if self.kind == Kind::Shelter {
            return;
        }
        let pole = if self.kind == Kind::Lamp { 0.14 } else { 0.085 };
        // A combined marker hangs off the canopy post. Don't plant another pole
        // in front of the passengers or put one through the middle of the bench.
        let offset = if sheltered {
            -1.27
        } else if bench {
            -0.99
        } else {
            0.
        };
        if !sheltered {
            let p = point(offset, 0., 0.);
            let base = ground((p[0], p[2])).unwrap_or(y) - y - 0.18;
            block(offset, base, 0., pole, h - base, pole, steel);
        }
        match self.kind {
            Kind::Lamp => {
                block(-0.75, h - 0.10, 0., 1.65, 0.11, 0.13, steel);
                block(-1.55, h - 0.20, 0., 0.80, 0.18, 0.38, steel);
                block(-1.55, h - 0.26, 0., 0.65, 0.06, 0.32, [1., 0.94, 0.72]);
                return;
            }
            Kind::Signal => {
                block(0., h - 0.91, 0., 0.36, 1.0, 0.22, [0.025; 3]);
                for (i, c) in [red, [0.45, 0.24, 0.015], [0.01, 0.22, 0.05]].into_iter().enumerate() {
                    block(0., h - 0.21 - 0.30 * i as f64, 0., 0.20, 0.2, 0.24, c);
                }
                return;
            }
            Kind::Sign if self.fixture.speed.is_none() => {
                block(0., h - 0.68, 0., 0.68, 0.68, 0.11, blue);
                return;
            }
            _ => {}
        }

        // Two-sided planar graphics, with depth offsets to keep the trim and
        // pictograms distinct. All distances on the face are in metres.
        let dark = [0.018; 3];
        for side in [-1., 1.] {
            let normal = [-v * side, 0., u * side];
            let at = |x: f64, dy: f64, depth: f64| point(offset + x * side, h - 0.41 + dy, if sheltered { -0.55 } else { 0. } + side * depth);
            let mut disc = |n: usize, r: f64, depth: f64, c| {
                let vertex = |k: usize| {
                    let a = (k as f64 + if n == 3 { 0. } else { 0.5 }) * std::f64::consts::TAU / n as f64;
                    at(r * a.sin(), -r * a.cos(), depth)
                };
                for k in 1..n - 1 {
                    mesh.triangle([0, k, k + 1].map(vertex), normal, [c; 3], [[0.; 2]; 3]);
                }
            };
            match self.kind {
                Kind::Stop => {
                    disc(8, 0.44, 0.055, white);
                    disc(8, 0.40, 0.063, red);
                }
                Kind::Yield => {
                    disc(3, 0.49, 0.055, red);
                    disc(3, 0.35, 0.063, white);
                }
                Kind::NoEntry => disc(12, 0.39, 0.055, red),
                Kind::Sign => {
                    disc(12, 0.39, 0.055, red);
                    disc(12, 0.30, 0.063, white);
                }
                _ => {}
            }
            let mut rect = |x: f64, dy: f64, w: f64, height: f64, depth: f64, c| {
                let face = [(-w, -height), (w, -height), (w, height), (-w, height)].map(|(a, b)| at(x + a / 2., dy + b / 2., depth));
                mesh.quad(face, normal, [c; 4]);
            };
            if transit {
                rect(0., 0., 0.60, 0.76, 0.055, blue);
                rect(0., 0.04, 0.49, 0.56, 0.063, white);
                rect(0., 0.04, 0.33, 0.32, 0.071, dark);
                rect(0., 0.09, 0.25, 0.13, 0.079, white);
                for x in [-0.10, 0.10] {
                    rect(x, -0.15, 0.065, 0.06, 0.071, dark);
                    rect(x, -0.06, 0.05, 0.035, 0.079, white);
                }
                if self.fixture.tram {
                    rect(0., 0.245, 0.035, 0.10, 0.071, dark);
                    rect(0., 0.29, 0.19, 0.025, 0.071, dark);
                }
            } else if self.kind == Kind::NoEntry {
                rect(0., 0., 0.56, 0.14, 0.065, white);
            } else if self.kind == Kind::Stop || self.fixture.speed.is_some() {
                // Compact strokes for the stop legend and numeric limits. Values
                // come only from explicit signs, never from a road speed tag.
                let mut glyph = |x: f64, scale: f64, mask: u8, c| {
                    for (bit, (u, v, w, t)) in
                        [(0., 1., 1., 0.2), (0.4, 0.5, 0.2, 1.), (0.4, -0.5, 0.2, 1.), (0., -1., 1., 0.2), (-0.4, -0.5, 0.2, 1.), (-0.4, 0.5, 0.2, 1.), (0., 0., 1., 0.2), (0., 0., 0.2, 2.)]
                            .into_iter()
                            .enumerate()
                    {
                        if mask & (1 << bit) != 0 {
                            rect(x + u * scale, v * scale, w * scale, t * scale, 0.074, c);
                        }
                    }
                };
                if let Some(speed) = self.fixture.speed {
                    let digits = speed.to_string();
                    for (i, n) in digits.bytes().enumerate() {
                        let mask = [63, 6, 91, 79, 102, 109, 125, 7, 127, 111][(n - b'0') as usize];
                        glyph((i as f64 - (digits.len() - 1) as f64 / 2.) * 0.15, 0.12, mask, dark);
                    }
                } else {
                    for (i, mask) in [109, 129, 63, 115].into_iter().enumerate() {
                        glyph((i as f64 - 1.5) * 0.15, 0.112, mask, white);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpx::{build_route, RawPoint},
        world::{parse_way_details, Footprint, Scenery, World},
    };
    use std::sync::Arc;

    fn route() -> Arc<Route> {
        Arc::new(build_route("street objects", &[7., 7.01].map(|lon| RawPoint { lat: 45., lon, ele: Some(110.) })).unwrap())
    }

    fn item(route: &Route, kind: Kind, at: Point) -> StreetObject {
        let (lat, lon) = route.to_lat_lon(at.0, at.1);
        StreetObject { kind, line: vec![[lat, lon]], height: None, crown: None, species: None, spacing: None, direction: None, fixture: Fixture::default() }
    }

    #[test]
    fn imports_surveyed_objects_and_skips_missing_coordinates() {
        let reply = r#"{"elements":[
            {"lat":45,"lon":7,"tags":{"natural":"tree","height":"13 m","diameter_crown":"5","genus":"Betula"}},
            {"geometry":[{"lat":45,"lon":7},{"lat":45,"lon":7.01}],"tags":{"natural":"tree_row","spacing":"6"}},
            {"lat":45,"lon":7.1,"tags":{"highway":"bus_stop"}},
            {"lat":45,"lon":7.2,"tags":{"traffic_sign":"DE:274-30"}},
            {"lat":45,"lon":7.3,"tags":{"highway":"street_lamp","height":"unknown"}},
            {"lat":45,"tags":{"natural":"tree"}},
            {"tags":{"natural":"tree_row"}}
        ]}"#;
        let objects = parse_way_details(reply).unwrap().objects;
        assert_eq!(objects.iter().map(|o| o.kind).collect::<Vec<_>>(), [Kind::Tree, Kind::Tree, Kind::Transit, Kind::Sign, Kind::Lamp]);
        assert_eq!((objects[0].species, objects[0].height, objects[0].crown), (Some(trees::BIRCH), Some(13.), Some(5.)));
        assert_eq!(objects[1].spacing, Some(6.));
        assert_eq!(objects[4].height, None);
        assert_eq!(serde_json::from_slice::<Vec<StreetObject>>(&serde_json::to_vec(&objects).unwrap()).unwrap(), objects);
    }

    #[test]
    fn mapped_stop_details_control_geometry_without_duplicate_track_markers() {
        let r = route();
        let reply = r#"{"elements":[
            {"lat":45,"lon":7,"tags":{"railway":"tram_stop","public_transport":"stop_position"}},
            {"lat":45,"lon":7,"tags":{"amenity":"shelter","shelter_type":"public_transport"}},
            {"lat":45,"lon":7,"tags":{"highway":"bus_stop","public_transport":"platform","tram":"yes","shelter":"yes","bench":"yes"}},
            {"lat":45,"lon":7,"tags":{"highway":"bus_stop","shelter":"no","bench":"no"}}
        ]}"#;
        let mut objects = parse_way_details(reply).unwrap().objects;
        let mut plain = objects.pop().unwrap();
        for (o, x) in objects.iter_mut().zip([246., 242., 239.]) {
            o.line = item(&r, o.kind, (x, 30.)).line;
        }
        plain.line = objects[2].line.clone();
        let render = |objects: Vec<StreetObject>, slope: f64| {
            let scene = Scene::for_course(&r, &Scenery { objects, ..Default::default() }, true);
            assert_eq!(scene.objects.chunks.values().flatten().count(), 1);
            let mut mesh = TriMesh::default();
            scene.objects.render((0, 0), |(x, _)| Some(110. + (x - 239.) * slope), &mut mesh, &mut Vec::new());
            mesh
        };
        let plain = render(vec![plain], 0.);
        let sheltered = render(objects.clone(), 0.15);
        assert!(sheltered.vertices() > plain.vertices() && sheltered.vertices() <= 500);
        assert!(sheltered.positions.chunks_exact(3).any(|p| p[1] > 112.7));
        assert!(plain.positions.chunks_exact(3).all(|p| p[1] < 112.7));
        assert_eq!(sheltered.positions, render(objects.clone(), 0.15).positions);
        assert!(sheltered.positions.chunks_exact(3).any(|p| p[1] < 109.75));
        let steep = render(objects, 1.);
        assert!(steep.positions.chunks_exact(3).all(|p| p[1] < 112.7));
    }

    #[test]
    fn mapped_speed_signs_are_bounded_and_do_not_come_from_road_limits() {
        let reply = r#"{"elements":[
            {"lat":45,"lon":7,"tags":{"traffic_sign":"maxspeed","maxspeed":"40"}},
            {"lat":45,"lon":7,"tags":{"traffic_sign":"maxspeed","maxspeed":"signals"}},
            {"lat":45,"lon":7,"tags":{"traffic_sign":"no_entry"}},
            {"lat":45,"lon":7,"tags":{"highway":"stop"}},
            {"lat":45,"lon":7,"tags":{"highway":"give_way"}},
            {"lat":45,"lon":7,"tags":{"highway":"secondary","maxspeed":"40"}}
        ]}"#;
        let signs = parse_way_details(reply).unwrap().objects;
        assert_eq!(signs.len(), 5);
        assert_eq!(signs[0].fixture.speed, Some(40));
        assert_eq!(signs[1].fixture.speed, None);
        assert_eq!(signs[2].kind, Kind::NoEntry);
        let draw = |o: &StreetObject| {
            let mut mesh = TriMesh::default();
            let sign = Placed { at: (0., 0.), kind: o.kind, axis: (1., 0.), fixture: o.fixture, height: None, crown: None, species: None };
            sign.draw(&mut mesh, 100., &|_| Some(100.));
            assert!(mesh.vertices() <= 410);
            assert!(mesh.positions.chunks_exact(3).all(|p| p[0].abs() < 0.5 && p[2].abs() < 0.2 && p[1] >= 99.8 && p[1] <= 102.7));
            mesh.positions
        };
        for sign in &signs {
            assert_eq!(draw(sign), draw(sign));
        }
        let mut other = signs[0].clone();
        other.fixture.speed = Some(80);
        assert_ne!(draw(&signs[0]), draw(&other));
    }

    #[test]
    fn row_spacing_crosses_vertices_and_chunks_without_duplicate_trees() {
        let r = route();
        let mut row = item(&r, Kind::Tree, (230., 30.));
        row.spacing = Some(6.);
        row.line.extend([(233., 30.), (249., 30.)].map(|p| item(&r, Kind::Tree, p).line[0]));
        let mut tree = item(&r, Kind::Tree, (236., 30.));
        tree.height = Some(15.);
        tree.crown = Some(6.);
        let scenery = Scenery { objects: vec![row, tree.clone(), tree], ..Default::default() };
        let world = World::with_map_course(r, None, 0., Some(&scenery), &[], true);
        let index = &world.scene.objects;
        assert_eq!(index.chunks[&(0, 0)].len(), 2);
        assert_eq!(index.chunks[&(1, 0)].len(), 2);
        assert!(index.near((239.9, 30.), 3.5));
        assert!(!index.near((239.9, 40.), 3.5));
        let a = world.chunk(0, 0);
        assert_eq!(a.trees, world.chunk(0, 0).trees);
        let planted: Vec<_> = a.trees.chunks_exact(TREE_FLOATS).filter(|v| (v[0] - 236.).hypot(v[2] - 30.) < 3.5).collect();
        assert_eq!(planted.len(), 1);
        let [w, _, h] = trees::sprite_frame(trees::BROADLEAF);
        assert!((h * planted[0][5] as f64 - 15.).abs() < 0.01);
        assert!((2. * w * planted[0][4] as f64 - 6.).abs() < 0.01);
    }

    #[test]
    fn fixtures_render_once_in_their_own_chunk_and_ignore_absent_ground() {
        let r = route();
        let objects = [Kind::Stop, Kind::Yield, Kind::Signal, Kind::Transit, Kind::Shelter, Kind::Lamp, Kind::Sign]
            .into_iter()
            .enumerate()
            .map(|(i, k)| item(&r, k, (20. + i as f64 * 8., 30.)))
            .collect::<Vec<_>>();
        let scene = Scene::for_course(&r, &Scenery { objects, ..Default::default() }, true);
        let mut mesh = TriMesh::default();
        let mut trees = Vec::new();
        scene.objects.render((1, 0), |_| Some(110.), &mut mesh, &mut trees);
        scene.objects.render((0, 0), |_| None, &mut mesh, &mut trees);
        assert!(mesh.positions.is_empty());
        scene.objects.render((0, 0), |_| Some(110.), &mut mesh, &mut trees);
        assert!(trees.is_empty());
        assert!(mesh.vertices() < 1200);
        for i in 0..7 {
            let at = 20. + i as f32 * 8.;
            let vertices = mesh.positions.chunks_exact(3).filter(|p| (p[0] - at).abs() < 3.);
            assert!(vertices.clone().any(|p| p[1] < 110.));
            assert!(vertices.clone().any(|p| p[1] > 112.));
            assert!(vertices.clone().all(|p| p.iter().all(|v| v.is_finite())));
        }
    }

    #[test]
    fn keep_objects_off_the_ride_and_out_of_buildings() {
        let r = route();
        let house = Footprint { height: 10., ring: [(25., 25.), (45., 25.), (45., 45.), (25., 45.), (25., 25.)].map(|p| item(&r, Kind::Tree, p).line[0]).to_vec(), ..Default::default() };
        let mut scenery = Scenery::default();
        let mesh = |s: &Scenery| World::with_map_course(r.clone(), None, 0., Some(s), std::slice::from_ref(&house), true).chunk(0, 0);
        let baseline = mesh(&scenery).buildings.positions;
        assert!(!baseline.is_empty());
        scenery.objects = vec![item(&r, Kind::Tree, (12., 0.)), item(&r, Kind::Lamp, (34., 35.)), item(&r, Kind::Tree, (31., 31.))];
        let blocked = mesh(&scenery);
        assert_eq!(blocked.buildings.positions, baseline);
        assert!(!blocked.trees.chunks_exact(TREE_FLOATS).any(|p| (p[0] == 12. && p[2] == 0.) || (p[0] == 31. && p[2] == 31.)));
        let lamp = item(&r, Kind::Lamp, (60., 18.));
        scenery.objects.extend([lamp.clone(), lamp]);
        let lamps = mesh(&scenery);
        assert_eq!(lamps.buildings.positions.len() - baseline.len(), 4 * 36 * 3);
        let signal = item(&r, Kind::Signal, (75., 0.));
        let scene = Scene::for_course(&r, &Scenery { objects: vec![signal], ..Default::default() }, true);
        let pole = scene.objects.chunks.values().flatten().next().unwrap();
        assert!(pole.at.1.abs() > scene.beside_route(&r, pole.at).unwrap().half);
    }
}
