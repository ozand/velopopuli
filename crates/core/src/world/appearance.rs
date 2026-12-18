//! Optional OSM building finishes and simple pitched roofs. Decode tags once at import.
use super::buildings::{leading_number, triangulate, BuildingMesh};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

type Rgb = [u8; 3];
type Point = (f64, f64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    wall: Option<Rgb>,
    wall_material: Option<Rgb>,
    #[serde(skip_serializing_if = "Option::is_none")]
    facade: Option<Facade>,
    roof: Option<Rgb>,
    roof_material: Option<Rgb>,
    shape: Option<Shape>,
    rise: Option<f32>,
    angle: Option<f32>,
    roof_levels: Option<f32>,
    across: Option<bool>,
    direction: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum Shape {
    Flat,
    Gabled,
    Hipped,
    Pyramidal,
    Skillion,
    Round,
    Dome,
    Cone,
    Gambrel,
    Mansard,
}

/// A single finish per surface. For multicoloured facades take the first recognised value.
fn colour(value: &str) -> Option<Rgb> {
    value.split(';').find_map(|s| {
        let name = s.trim().to_ascii_lowercase();
        if let Some(hex) = name.strip_prefix('#') {
            if !hex.as_bytes().iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let code = u32::from_str_radix(hex, 16).ok()?;
            return match hex.len() {
                3 => Some([8, 4, 0].map(|shift| (((code >> shift) & 15) * 17) as u8)),
                6 => Some([(code >> 16) as u8, (code >> 8) as u8, code as u8]),
                _ => None,
            };
        }
        Some(match name.replace([' ', '_', '-'], "").as_str() {
            "white" => [245, 245, 245],
            "black" => [30, 30, 30],
            "beige" => [235, 222, 193],
            "cream" => [255, 241, 208],
            "ivory" => [255, 255, 240],
            "silver" => [192, 192, 192],
            "grey" | "gray" => [144, 144, 144],
            "lightgrey" | "lightgray" => [211, 211, 211],
            "dimgray" | "dimgrey" => [105, 105, 105],
            "rosybrown" => [188, 143, 143],
            "antiquewhite" => [250, 235, 215],
            "darkgrey" | "darkgray" => [80, 80, 80],
            "brown" => [139, 85, 56],
            "lightbrown" | "tan" => [205, 164, 119],
            "darkbrown" => [83, 53, 41],
            "red" => [195, 54, 46],
            "darkred" | "maroon" => [128, 25, 24],
            "yellow" => [245, 213, 74],
            "orange" => [234, 139, 49],
            "pink" => [243, 176, 178],
            "blue" => [56, 104, 181],
            "lightblue" => [165, 204, 231],
            "darkblue" => [38, 62, 107],
            "green" => [48, 132, 66],
            "lightgreen" => [153, 209, 147],
            "darkgreen" => [31, 83, 56],
            "purple" => [128, 60, 130],
            "violet" => [167, 114, 185],
            "turquoise" => [85, 184, 182],
            _ => return None,
        })
    })
}

// IDs occupy integral blocks of the repeating window U coordinate. Keep in
// sync with terrain.ts and native/shader.wgsl. The texture and mesh layout stay unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
enum Facade {
    Brick = 1,
    Stone = 2,
    Panel = 3,
    Glass = 4,
    Timber = 5,
    Metal = 6,
    Plaster = 7,
}

fn finish(name: &str) -> Option<(Rgb, Option<Facade>)> {
    use Facade::*;
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "brick" | "bricks" | "red_brick" => ([173, 94, 67], Some(Brick)),
        "stone" | "sandstone" | "limestone" => ([187, 168, 139], Some(Stone)),
        "concrete" | "cement_block" | "concrete_block" | "concrete_panels" | "panel" | "panels" | "prefab" => ([161, 157, 150], Some(Panel)),
        "glass" | "glassfront" => ([109, 151, 167], Some(Glass)),
        "plaster" | "stucco" | "render" => ([228, 216, 195], Some(Plaster)),
        "wood" | "timber" | "wooden" => ([155, 112, 74], Some(Timber)),
        "metal" | "tin" | "metal_plates" | "steel" | "zinc" | "aluminium" => ([145, 153, 161], Some(Metal)),
        "copper" => ([97, 139, 119], Some(Metal)),
        "roof_tiles" | "tiles" | "tile" | "clay_tiles" | "terracotta" => ([168, 79, 49], Some(Stone)),
        "slate" => ([77, 84, 93], Some(Stone)),
        "tar_paper" | "bitumen" | "asphalt" | "felt" => ([66, 67, 69], None),
        "grass" | "green_roof" | "vegetation" => ([100, 130, 67], None),
        "thatch" => ([166, 137, 89], None),
        "plastic" | "vinyl" | "porcelain_stoneware" => ([210, 208, 201], Some(Panel)),
        _ => return None,
    })
}

fn material(name: &str) -> Option<Rgb> {
    finish(name).map(|(colour, _)| colour)
}

impl Appearance {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn retain(&mut self, older: &Self) {
        self.wall = self.wall.or(older.wall);
        if self.wall_material.is_none() {
            self.wall_material = older.wall_material;
            self.facade = older.facade;
        }
        self.roof = self.roof.or(older.roof);
        self.roof_material = self.roof_material.or(older.roof_material);
        self.shape = self.shape.or(older.shape);
        self.rise = self.rise.or(older.rise);
        self.angle = self.angle.or(older.angle);
        self.roof_levels = self.roof_levels.or(older.roof_levels);
        self.across = self.across.or(older.across);
        self.direction = self.direction.or(older.direction);
    }

    pub(super) fn from_tags(tags: &HashMap<String, String>) -> Self {
        let text = |k: &str| tags.get(k).map_or("", String::as_str);
        Self::read(text, |k| leading_number(text(k)))
    }

    pub(super) fn read<'a>(text: impl Fn(&str) -> &'a str, number: impl Fn(&str) -> Option<f32>) -> Self {
        let wall_finish = text("building:material").split(';').find_map(finish);
        let shape = match text("roof:shape") {
            "" => text("building:roof:shape"),
            value => value,
        };
        Self {
            wall: colour(text("building:colour")).or_else(|| colour(text("building:color"))),
            wall_material: wall_finish.map(|(colour, _)| colour),
            facade: wall_finish.and_then(|(_, kind)| kind),
            roof: colour(text("roof:colour")).or_else(|| colour(text("roof:color"))),
            roof_material: material(text("roof:material")),
            shape: match shape {
                "flat" => Some(Shape::Flat),
                "gabled" | "pitched" => Some(Shape::Gabled),
                "hipped" => Some(Shape::Hipped),
                "pyramidal" => Some(Shape::Pyramidal),
                "skillion" => Some(Shape::Skillion),
                "round" => Some(Shape::Round),
                "dome" => Some(Shape::Dome),
                "cone" => Some(Shape::Cone),
                "gambrel" => Some(Shape::Gambrel),
                "mansard" => Some(Shape::Mansard),
                "" => None,
                _ => Some(Shape::Flat),
            },
            rise: number("roof:height").filter(|h| (0.0..=150.).contains(h)),
            angle: number("roof:angle").filter(|a| (0.0..90.).contains(a)),
            roof_levels: number("roof:levels").filter(|n| (1.0..=30.).contains(n) && n.fract() == 0.),
            direction: number("roof:direction")
                .filter(|d| (0.0..=360.0).contains(d))
                .or_else(|| ["N", "NE", "E", "SE", "S", "SW", "W", "NW"].iter().position(|&s| s == text("roof:direction")).map(|i| i as f32 * 45.)),
            across: match text("roof:orientation") {
                "across" => Some(true),
                "along" => Some(false),
                _ => None,
            },
        }
    }

    /// Reserve a negative range only for tagged walls. The offset is a whole
    /// number of texture repeats so the original window grid stays aligned.
    pub(super) fn wall_offset(&self, bays: f32) -> f32 {
        self.facade.filter(|_| bays < 512.).map_or(0., |kind| -1024. * f32::from(kind as u8))
    }

    /// Rendering only. Keep guessed finishes out of the surveyed footprint cache.
    pub(super) fn home_wall(mut self, variant: usize) -> Self {
        if self.wall_material.is_none() {
            let (colour, finish) = match variant {
                0 => ([174, 123, 86], Facade::Timber),
                1 => ([177, 105, 78], Facade::Brick),
                2 => ([171, 187, 176], Facade::Timber),
                3 => ([184, 197, 207], Facade::Plaster),
                _ => ([235, 219, 180], Facade::Plaster),
            };
            self.wall_material = Some(colour);
            self.facade = Some(finish);
        }
        self
    }

    pub(super) fn wall_colour(&self, fallback: [f64; 3]) -> [f64; 3] {
        self.wall.or(self.wall_material).map_or(fallback, |c| c.map(|v| f64::from(v) / 255.))
    }

    pub(super) fn roof_colour(&self, fallback: [f64; 3]) -> [f64; 3] {
        self.roof.or(self.roof_material).map_or(fallback, |c| c.map(|v| f64::from(v) / 255.))
    }
}

// A pitched roof is the lower envelope of its faces. Clip each
// footprint triangle to the active plane, so ridges never bridge concave bays.
#[derive(Clone, Copy)]
struct Plane {
    axis: Point,
    start: f64,
    run: f64,
}

fn dot(p: Point, q: Point) -> f64 {
    p.0 * q.0 + p.1 * q.1
}
fn mix(a: Point, b: Point, t: f64) -> Point {
    (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))
}

impl Plane {
    fn height(self, p: Point) -> f64 {
        (dot(p, self.axis) - self.start) / self.run
    }
}

pub(super) struct Roof {
    planes: Vec<Plane>,
    /// A dome uses several shrinking rings. A cone needs only the apex.
    radial: Option<(Point, usize)>,
    pub rise: f64,
}

impl Roof {
    pub fn plan(style: Appearance, ring: &[Point], simple_house: bool, max_rise: f64) -> Option<Self> {
        let shape = style.shape.or_else(|| (simple_house || style.rise.is_some() || style.angle.is_some() || style.roof_levels.is_some()).then_some(Shape::Gabled))?;
        if shape == Shape::Flat || max_rise <= 0. || ring.len() < 3 {
            return None;
        }
        let (length, (dx, dz)) = ring
            .iter()
            .zip(ring.iter().cycle().skip(1))
            .map(|(a, b)| {
                let d = (b.0 - a.0, b.1 - a.1);
                (d.0.hypot(d.1), d)
            })
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        if length < 0.1 {
            return None;
        }
        // OSM roof direction is downhill, clockwise from north. In local
        // coordinates +z is south and the roof normal points uphill.
        let axis = if let Some(degrees) = style.direction {
            let (sin, cos) = f64::from(degrees).to_radians().sin_cos();
            (cos, sin)
        } else if style.across == Some(true) {
            (-dz / length, dx / length)
        } else {
            (dx / length, dz / length)
        };
        let normal = (-axis.1, axis.0);
        let extent = |dir| ring.iter().map(|&p| dot(p, dir)).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| (lo.min(x), hi.max(x)));
        let (a, b) = extent(normal);
        let (c, d) = extent(axis);
        if b - a < 0.1 || d - c < 0.1 {
            return None;
        }
        // A compact plan has no clear long ridge. Four slopes close the
        // ends without choosing a gable direction from nearly equal edges.
        let untagged = style.shape.is_none() && style.direction.is_none() && style.across.is_none() && style.angle.is_none() && style.rise.is_none() && style.roof_levels.is_none();
        let compact = (b - a).min(d - c) >= 0.9 * (b - a).max(d - c);
        let shape = if untagged && compact { Shape::Hipped } else { shape };
        let run = match shape {
            Shape::Skillion => b - a,
            Shape::Hipped | Shape::Mansard | Shape::Dome | Shape::Cone => (b - a).min(d - c) * 0.5,
            _ => (b - a) * 0.5,
        };
        let rise = if let Some(h) = style.rise {
            f64::from(h)
        } else if let Some(angle) = style.angle {
            run * f64::from(angle).to_radians().tan()
        } else if let Some(n) = style.roof_levels {
            f64::from(n) * 3.
        } else {
            (0.64 * run).min(3.2)
        };
        let rise = rise.min(max_rise);
        if rise < 0.05 {
            return None;
        }
        if matches!(shape, Shape::Dome | Shape::Cone) {
            let centre = (ring.iter().map(|p| p.0).sum::<f64>() / ring.len() as f64, ring.iter().map(|p| p.1).sum::<f64>() / ring.len() as f64);
            // The ring winds positively. Every edge must see the apex from
            // inside. Otherwise a radial fan could cover an exterior recess.
            if ring.iter().zip(ring.iter().cycle().skip(1)).any(|(a, b)| (b.0 - a.0) * (centre.1 - a.1) <= (b.1 - a.1) * (centre.0 - a.0)) {
                return None;
            }
            return Some(Self { planes: Vec::new(), radial: Some((centre, if shape == Shape::Dome { 5 } else { 1 })), rise });
        }
        let mut planes = vec![Plane { axis: normal, start: a, run }];
        if shape != Shape::Skillion {
            planes.push(Plane { axis: (-normal.0, -normal.1), start: -b, run });
        }
        if matches!(shape, Shape::Hipped | Shape::Pyramidal | Shape::Mansard) {
            let run = if shape == Shape::Pyramidal { (d - c) * 0.5 } else { run };
            planes.push(Plane { axis, start: c, run });
            planes.push(Plane { axis: (-axis.0, -axis.1), start: -d, run });
        }
        // The same clipping code handles a barrel vault and a broken pitch.
        // Each pair gives a fraction of the run and its fraction of the rise.
        let profile: &[(f64, f64)] = match shape {
            // Quarter ellipse sampled at 22.5 degree intervals, from eave to ridge.
            Shape::Round => &[(0., 0.), (0.07612, 0.38268), (1. - std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2), (0.61732, 0.92388), (1., 1.)],
            Shape::Gambrel | Shape::Mansard => &[(0., 0.), (0.3, 0.7), (1., 1.)],
            _ => &[],
        };
        if !profile.is_empty() {
            planes = planes
                .into_iter()
                .flat_map(|plane| {
                    profile.windows(2).map(move |pair| {
                        let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
                        let run = plane.run * (x1 - x0) / (y1 - y0);
                        Plane { axis: plane.axis, start: plane.start + x0 * plane.run - y0 * run, run }
                    })
                })
                .collect();
        }
        Some(Self { planes, radial: None, rise })
    }

    pub fn draw(&self, mesh: &mut BuildingMesh, ring: &[Point], eaves: f64, roof: [f32; 3], wall: [f32; 3]) {
        let uv = [[0.04; 2]; 3];
        let at = |p: Point, h: f64| [p.0, eaves + self.rise * h.clamp(0., 1.), p.1];
        if let Some((centre, steps)) = self.radial {
            let mut lower = (0., 1.);
            for i in 1..=steps {
                let upper = if i == steps { (1., 0.) } else { (std::f64::consts::FRAC_PI_2 * i as f64 / steps as f64).sin_cos() };
                let row = |p, (h, scale)| at(mix(centre, p, scale), h);
                for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                    let (lo_a, lo_b, hi_b) = (row(a, lower), row(b, lower), row(b, upper));
                    mesh.triangle([lo_a, lo_b, hi_b], [0., 1., 0.], [roof; 3], uv);
                    if i < steps {
                        mesh.triangle([lo_a, hi_b, row(a, upper)], [0., 1., 0.], [roof; 3], uv);
                    }
                }
                lower = upper;
            }
            return;
        }
        let triangles = triangulate(ring);
        let mut polygon = Vec::with_capacity(8);
        let mut next = Vec::with_capacity(8);
        for (i, &plane) in self.planes.iter().enumerate() {
            let others = || self.planes.iter().enumerate().filter_map(|(j, &p)| (i != j).then_some(p));
            for tri in &triangles {
                polygon.clear();
                polygon.extend(tri.map(|k| ring[k]));
                for other in others() {
                    let Some(mut a) = polygon.last().copied() else { break };
                    next.clear();
                    for &b in &polygon {
                        let da = plane.height(a) - other.height(a);
                        let db = plane.height(b) - other.height(b);
                        if (da <= 0.) != (db <= 0.) {
                            next.push(mix(a, b, da / (da - db)));
                        }
                        if db <= 0. {
                            next.push(b);
                        }
                        a = b;
                    }
                    std::mem::swap(&mut polygon, &mut next);
                }
                for k in 2..polygon.len() {
                    let face = [polygon[0], polygon[k - 1], polygon[k]].map(|p| at(p, plane.height(p)));
                    mesh.triangle(face, [0., 1., 0.], [roof; 3], uv);
                }
            }

            // Close the gable (or the upper part of a stepped footprint) only
            // along the section of wall under this face.
            for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
                for other in others() {
                    let da = plane.height(a) - other.height(a);
                    let db = plane.height(b) - other.height(b);
                    if da > 0. && db > 0. {
                        hi = 0.;
                        break;
                    }
                    if da > 0. {
                        lo = lo.max(da / (da - db));
                    }
                    if db > 0. {
                        hi = hi.min(da / (da - db));
                    }
                }
                if hi <= lo {
                    continue;
                }
                let (p, q) = (mix(a, b, lo), mix(a, b, hi));
                let out = [q.1 - p.1, 0., p.0 - q.0];
                let (u, v) = (at(p, plane.height(p)), at(q, plane.height(q)));
                mesh.triangle([at(p, 0.), at(q, 0.), v], out, [wall; 3], uv);
                mesh.triangle([at(p, 0.), v, u], out, [wall; 3], uv);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::{parse_overpass, World};
    use std::sync::Arc;

    #[test]
    fn colours_and_materials_survive_cache_and_reach_the_mesh() {
        let reply = r##"{"elements":[{"id":1,"tags":{"building":"yes","height":"12","building:levels":"3","building:colour":"#f00","building:material":"brick","roof:material":"metal","roof:colour":"#0000ff","roof:shape":"hipped","roof:height":"3 m"},"geometry":[{"lat":0,"lon":0},{"lat":0,"lon":1},{"lat":1,"lon":1},{"lat":0,"lon":0}]}]}"##;
        let cached = serde_json::to_string(&parse_overpass(reply).unwrap()).unwrap();
        let mut f: Vec<crate::world::Footprint> = serde_json::from_str(&cached).unwrap();
        let route = Arc::new(build_route("flat", &[RawPoint { lat: 45., lon: 7., ele: Some(100.) }, RawPoint { lat: 45.01, lon: 7., ele: Some(100.) }]).unwrap());
        f[0].ring = [(30., 30.), (50., 30.), (50., 40.), (30., 40.), (30., 30.)]
            .map(|(x, z)| {
                let (lat, lon) = route.to_lat_lon(x, z);
                [lat, lon]
            })
            .to_vec();
        let build = |f: &[_]| World::new(route.clone(), None, 0.).with_buildings(f).buildings.mesh(0, 0);
        let mesh = build(&f);
        let roof = |m: &BuildingMesh| m.positions.chunks_exact(3).map(|p| p[1]).fold(f32::NEG_INFINITY, f32::max);
        assert!(mesh.colors.chunks_exact(3).any(|p| p[0] > 0.5 && p[1] == 0. && p[2] == 0.));
        assert!(mesh.colors.chunks_exact(3).any(|p| p[0] == 0. && p[1] == 0. && p[2] > 0.5));
        assert!(mesh.normals.chunks_exact(3).any(|n| n[1] > 0. && n[1] < 0.99));
        f[0].appearance.wall = None;
        f[0].appearance.roof = None;
        let material_mesh = build(&f);
        assert_ne!(material_mesh.colors, mesh.colors);
        f[0].appearance.facade = None;
        f[0].appearance.wall_material = None;
        let plain = build(&f);
        assert_ne!(material_mesh.colors, plain.colors);
        assert_eq!(roof(&mesh), roof(&plain));
        assert_eq!(plain.colors, build(&f).colors);
        assert_eq!(mesh.positions, plain.positions);
        let mut tagged = false;
        for (u, original) in mesh.uvs.chunks_exact(2).zip(plain.uvs.chunks_exact(2)) {
            if u[0] < -512. {
                tagged = true;
                assert_eq!(u[0] + 1024., original[0]);
            } else {
                assert_eq!(u[0], original[0]);
            }
            assert_eq!(u[1], original[1]);
        }
        assert!(tagged);
    }

    #[test]
    fn mapped_colour_and_window_phase_are_independent_of_material() {
        for (index, tag) in ["brick", "stone", "concrete_panels", "glass", "wood", "metal_plates", "plaster"].into_iter().enumerate() {
            let style = Appearance::from_tags(&HashMap::from([("building:colour".into(), "#fff".into()), ("building:material".into(), tag.into())]));
            let cached: Appearance = serde_json::from_str(&serde_json::to_string(&style).unwrap()).unwrap();
            assert_eq!(cached.wall_colour([0.; 3]), [1.; 3]);
            let u = cached.wall_offset(6.);
            assert_eq!(u, -1024. * (index + 1) as f32);
            assert_eq!((0.5 - (u + 6.) / 1024.).floor(), (index + 1) as f32);
            assert_eq!(cached.wall_offset(512.), 0.);
            let mut merged = Appearance::default();
            merged.retain(&cached);
            assert_eq!(merged, cached);
        }
        let unknown = Appearance::from_tags(&HashMap::from([("building:material".into(), "unrecognised".into())]));
        assert_eq!(unknown.wall_offset(7.), 0.);
        assert_eq!(unknown.wall_colour([0.3; 3]), [0.3; 3]);
    }

    #[test]
    fn supported_finishes_have_precedence_and_bad_tags_fail_safely() {
        assert_eq!(colour("xyz;#3a8538"), Some([58, 133, 56]));
        assert_eq!(colour("Light Grey;red"), colour("lightgray"));
        assert_eq!(colour("#xyzzzz"), None);
        assert_eq!(colour("unknown"), None);
        assert_eq!(material("not_mapped"), None);
        let old = Appearance::from_tags(&HashMap::from([("building:colour".into(), "#abc".into())]));
        let mut style = Appearance::from_tags(&HashMap::from([("building:material".into(), "brick".into()), ("roof:colour".into(), "??".into()), ("roof:material".into(), "slate".into())]));
        assert_eq!(style.roof_colour([0.; 3]), material("slate").unwrap().map(|n| f64::from(n) / 255.));
        style.retain(&old);
        assert_eq!(style.wall, Some([170, 187, 204]));
        assert_eq!(style.wall_colour([0.; 3]), old.wall_colour([0.; 3]));
    }

    #[test]
    fn curved_and_broken_roofs_keep_eaves_peak_and_footprint() {
        let ring = [(0., 0.), (18., 0.), (18., 12.), (0., 12.)];
        let plan = |shape: &str, ring: &[Point]| {
            let style = Appearance::from_tags(&HashMap::from([("roof:shape".into(), shape.into()), ("roof:height".into(), "9".into())]));
            let cached: Appearance = serde_json::from_str(&serde_json::to_string(&style).unwrap()).unwrap();
            Roof::plan(cached, ring, false, 4.)
        };
        for shape in ["round", "dome", "cone", "gambrel", "mansard"] {
            let roof = plan(shape, &ring).unwrap();
            let mut mesh = BuildingMesh::default();
            roof.draw(&mut mesh, &ring, 12., [1.; 3], [0.; 3]);
            let points = || mesh.positions.chunks_exact(3);
            assert!(mesh.normals.iter().all(|n| n.is_finite()));
            assert!(points().all(|p| (0.0..=18.).contains(&p[0]) && (12.0..=16.).contains(&p[1]) && (0.0..=12.).contains(&p[2])), "{shape}");
            assert!(points().any(|p| p[1] == 12.) && points().any(|p| p[1] == 16.), "{shape}");
            assert_eq!(points().any(|p| p[1] > 12.001 && p[1] < 15.999), shape != "cone", "{shape}");
            let area: f32 = mesh.positions.chunks_exact(9).map(|p| ((p[3] - p[0]) * (p[8] - p[2]) - (p[6] - p[0]) * (p[5] - p[2])).abs() / 2.).sum();
            assert!((area - 216.).abs() < 0.01, "{shape} {area}");
        }
        let u_shape = [(0., 0.), (18., 0.), (18., 12.), (15., 12.), (15., 2.), (3., 2.), (3., 12.), (0., 12.)];
        assert!(plan("dome", &u_shape).is_none());
        assert!(plan("cone", &u_shape).is_none());
        assert!(plan("round", &[(0., 0.), (1., 0.), (2., 0.)]).is_none());
    }

    #[test]
    fn compact_home_defaults_to_hips_without_overriding_mapped_roof_geometry() {
        let ring = [(0., 0.), (10., 0.), (10., 10.), (0., 10.)];
        let plan = |shape: &str| Roof::plan(Appearance::from_tags(&HashMap::from([("roof:shape".into(), shape.into())])), &ring, true, 2.);
        let inferred = plan("").unwrap();
        assert_eq!(inferred.planes.len(), 4);
        assert_eq!(inferred.rise, 2.);
        assert_eq!(plan("gabled").unwrap().planes.len(), 2);
        assert!(plan("flat").is_none());
        assert!(plan("unsupported").is_none());
    }

    #[test]
    fn roof_dimensions_and_concave_footprints() {
        let ring = [(0., 0.), (20., 0.), (20., 5.), (10., 5.), (10., 10.), (0., 10.)];
        let plan = |shape: &str, tag: &str, value: &str| Roof::plan(Appearance::from_tags(&HashMap::from([("roof:shape".into(), shape.into()), (tag.into(), value.into())])), &ring, true, 7.);
        assert!(plan("flat", "roof:height", "6").is_none());
        assert!(plan("unknown", "roof:height", "6").is_none());
        assert_eq!(plan("hipped", "roof:levels", "2").unwrap().rise, 6.);
        assert_eq!(plan("gabled", "roof:height", "9").unwrap().rise, 7.);
        assert!((plan("gabled", "roof:angle", "45").unwrap().rise - 5.).abs() < 1e-6);
        let east = plan("skillion", "roof:direction", "90").unwrap();
        assert!(east.planes[0].height((0., 0.)) > east.planes[0].height((20., 0.)));
        for shape in ["gabled", "skillion", "hipped", "pyramidal", "round", "gambrel", "mansard"] {
            let roof = plan(shape, "roof:height", "3").unwrap();
            let mut mesh = BuildingMesh::default();
            roof.draw(&mut mesh, &ring, 12., [1.; 3], [0.; 3]);
            let mut area = 0.;
            for tri in mesh.positions.chunks_exact(9) {
                assert!(tri.chunks_exact(3).all(|p| (12.0..=15.0).contains(&p[1])));
                let x = (tri[0] + tri[3] + tri[6]) / 3.;
                let z = (tri[2] + tri[5] + tri[8]) / 3.;
                assert!(x <= 10. || z <= 5.);
                area += ((tri[3] - tri[0]) * (tri[8] - tri[2]) - (tri[6] - tri[0]) * (tri[5] - tri[2])).abs() / 2.;
            }
            assert!((area - 150.).abs() < 0.01, "{shape} {area}");
        }
    }
}
