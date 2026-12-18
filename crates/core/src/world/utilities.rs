//! Roadside distribution lines. Only survey evidence is cached. An estimated
//! pair must stay on the same side of one locally continuous village road.
use super::{
    scenery::{to_segment, HEADROOM},
    surface::Element,
    venue, RoadKind, TriMesh, World, CHUNK, OPEN,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

type Point = (f64, f64);
type Cell = (i32, i32);
fn cell(p: Point) -> Cell {
    ((p.0 / CHUNK).floor() as i32, (p.1 / CHUNK).floor() as i32)
}
fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Utility {
    Pole { id: u64, at: [f64; 2], height: f64 },
    Line { id: u64, nodes: Vec<u64>, path: Vec<[f64; 2]>, buried: bool },
}
impl Utility {
    pub fn key(&self) -> (bool, u64) {
        match self {
            Self::Pole { id, .. } => (false, *id),
            Self::Line { id, .. } => (true, *id),
        }
    }
    pub(super) fn parse(e: &Element) -> Option<Self> {
        let id = e.id?;
        let tag = |key| e.tags.get(key).map(String::as_str);
        let power = tag("power");
        let buried = matches!(tag("location"), Some("underground" | "underwater" | "indoor" | "tunnel")) || tag("tunnel") == Some("yes") || power == Some("cable");
        if matches!(power, Some("line" | "minor_line" | "cable")) && e.geometry.len() >= 2 {
            let path = e.geometry.iter().map(|p| [p.lat, p.lon]).collect();
            let nodes = if e.geometry.len() == e.nodes.len() { e.nodes.clone() } else { vec![] };
            return Some(Self::Line { id, nodes, path, buried });
        }
        if buried || !(matches!(power, Some("pole" | "tower")) || tag("man_made") == Some("utility_pole")) {
            return None;
        }
        let height = tag("height").and_then(super::buildings::leading_number).filter(|v| (3. ..=50.).contains(v)).map(f64::from).unwrap_or(if power == Some("tower") { 18. } else { 8.5 });
        let at = [e.lat?, e.lon?];
        (at[0].abs() <= 90. && at[1].abs() <= 180.).then_some(Self::Pole { id, at, height })
    }
}

#[derive(Clone, Copy)]
struct Pole {
    p: Point,
    top: f64,
}
#[derive(Default)]
pub(super) struct Grid {
    poles: HashMap<Cell, Vec<Pole>>,
    wires: HashMap<Cell, Vec<(Pole, Pole)>>,
}
impl Grid {
    fn add(&mut self, world: &mut World, p: Point, height: f64) -> Option<Pole> {
        let (x, z) = p;
        let scene = &world.scene;
        let key = cell(p);
        if scene.water.at(x, z)
            || scene.paving.contains(p)
            || scene.near_gate(x, z, 1.5)
            || scene.objects.near(p, 1.4)
            || world.buildings.near(x, z, 0.5)
            || world.field.nearest_sample(x, z).is_none_or(|(d, i)| d < world.half_width(i) + 1.2)
            || scene.roads_in(key.0, key.1).any(|s| to_segment(p, s.a, s.b) < s.half + 0.85 || super::pavement::contains(&s.corners, p))
        {
            return None;
        }
        let list = self.poles.entry(key).or_default();
        if list.len() >= 64 {
            return None;
        }
        let pole = Pole { p, top: world.field.surface(x, z).0 + height };
        world.scene.objects.reserve(p);
        list.push(pole);
        Some(pole)
    }

    fn connect(&mut self, world: &World, a: Pole, b: Pole, estimated: bool) {
        let len = distance(a.p, b.p);
        if !(5. ..=105.).contains(&len) {
            return;
        }
        let steps = (len / 2.).ceil() as usize;
        for k in 0..=steps {
            let [x, y, z] = wire(a, b, k as f64 / steps as f64);
            let ground = world.field.surface(x, z).0;
            if y - ground < HEADROOM + 0.5 || world.buildings.covers(x, z) {
                return;
            }
            if world.profiled_pavement_at((x, z)).is_some_and(|h| y - h < HEADROOM + 0.5) {
                return;
            }
            if let Some((d, i)) = world.field.nearest_sample(x, z) {
                if d < world.half_width(i) + 0.75 && (estimated || world.field.kinds()[i] != OPEN || y < world.route.ele[i] as f64 + world.rider_lift(i) + HEADROOM + 0.5) {
                    return;
                }
            }
        }
        self.wires.entry(cell(a.p)).or_default().push((a, b));
    }

    pub(super) fn prepare(world: &mut World, features: &[Utility]) -> Self {
        let mut grid = Self::default();
        let mut mapped = HashMap::new();
        let mut covered = HashSet::new();
        for f in features {
            match f {
                Utility::Pole { id, at, height } => {
                    let p = world.route.to_local(at[0], at[1]);
                    covered.insert(cell(p));
                    if let Some(pole) = grid.add(world, p, *height) {
                        mapped.insert(*id, pole);
                    }
                }
                Utility::Line { path, .. } => {
                    for pair in path.windows(2) {
                        let [a, b] = [pair[0], pair[1]].map(|p| world.route.to_local(p[0], p[1]));
                        // Long underground sections may have no intermediate poles.
                        let n = (distance(a, b) / CHUNK).ceil().clamp(1., 64.) as usize;
                        for i in 0..=n {
                            let t = i as f64 / n as f64;
                            covered.insert(cell((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)));
                        }
                    }
                }
            }
        }
        let mut joined = HashSet::new();
        for f in features {
            if let Utility::Line { nodes, buried: false, .. } = f {
                for pair in nodes.windows(2) {
                    let (i, j) = (pair[0], pair[1]);
                    if let (Some(&a), Some(&b)) = (mapped.get(&i), mapped.get(&j)) {
                        if joined.insert((i.min(j), i.max(j))) {
                            grid.connect(world, a, b, false);
                        }
                    }
                }
            }
        }

        // Sample each mapped road once, even if the GPX doubles back. Strip
        // distances are continuous across bends within a single road chain.
        let mut last: Option<(usize, Pole, Point)> = None;
        for index in 0..world.scene.road_strips.len() {
            let street = &world.scene.road_strips[index];
            if street.cap || street.casing || !matches!(street.kind, RoadKind::Minor | RoadKind::Main) || street.half > 5.5 {
                continue;
            }
            let Some((chain, _)) = street.profile_segment else { continue };
            let (start, end) = street.along;
            let station = 14. + ((start - 14.) / 38.).ceil() * 38.;
            // Each strip is at most 20 metres long.
            if station >= end || end - start < 0.01 {
                continue;
            }
            let previous = last.take();
            let dir = ((street.b.0 - street.a.0) / (end - start), (street.b.1 - street.a.1) / (end - start));
            let at = (street.a.0 + dir.0 * (station - start), street.a.1 + dir.1 * (station - start));
            let (cx, cz) = cell(at);
            if !world.buildings.rural_verge(at) || (cx - 1..=cx + 1).any(|u| (cz - 1..=cz + 1).any(|v| covered.contains(&(u, v)))) {
                continue;
            }
            let Some((d, i)) = world.field.nearest_sample(at.0, at.1) else { continue };
            if d > 12. || world.field.kinds()[i] != OPEN {
                continue;
            }
            let setback = street.half + 2.7;
            let p = (at.0 - dir.1 * setback, at.1 + dir.0 * setback);
            if world.scene.forest.at(p.0, p.1) || world.scene.industrial.at(p.0, p.1) || world.scene.park.at(p.0, p.1) {
                continue;
            }
            if (cx - 1..=cx + 1).any(|u| (cz - 1..=cz + 1).any(|v| grid.poles.get(&(u, v)).is_some_and(|poles| poles.iter().any(|a| distance(a.p, p) < 20.)))) {
                continue;
            }
            if let Some(b) = grid.add(world, p, 8.5) {
                if let Some((_, a, _)) = previous.filter(|(c, a, u)| *c == chain && (27. ..=49.).contains(&distance(a.p, b.p)) && u.0 * dir.0 + u.1 * dir.1 > 0.94) {
                    grid.connect(world, a, b, true);
                }
                last = Some((chain, b, dir));
            }
        }
        grid
    }

    pub(super) fn draw(&self, key: Cell, ground: impl Fn(Point) -> f64, mesh: &mut TriMesh) {
        for &pole in self.poles.get(&key).into_iter().flatten() {
            let (x, z) = pole.p;
            let y = ground(pole.p) - 0.25;
            venue::post(mesh, [x, y, z], (pole.top - y).max(0.5), 0.21, [0.56, 0.54, 0.49]);
            venue::post(mesh, [x, pole.top - 0.44, z], 0.46, 0.29, [0.21, 0.23, 0.24]);
        }
        for &(a, b) in self.wires.get(&key).into_iter().flatten() {
            for i in 0..8 {
                venue::beam(mesh, wire(a, b, i as f64 / 8.), wire(a, b, (i + 1) as f64 / 8.), 0.042, 0.042, [0.14, 0.15, 0.16]);
            }
        }
    }
}

fn wire(a: Pole, b: Pole, t: f64) -> [f64; 3] {
    let sag = (distance(a.p, b.p) * 0.024).min(1.7);
    [a.p.0 + (b.p.0 - a.p.0) * t, a.top + (b.top - a.top) * t - 0.22 - 4. * sag * t * (1. - t), a.p.1 + (b.p.1 - a.p.1) * t]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gpx::{build_route, RawPoint},
        world::{parse_way_details, BuildingUse, Footprint, Label, Road, Scenery},
    };
    use std::sync::Arc;
    fn route() -> Arc<crate::gpx::Route> {
        Arc::new(build_route("route", &[-0.006, 0.006].map(|lon| RawPoint { lat: 0., lon, ele: Some(100.) })).unwrap())
    }
    fn replay(data: &str) -> World {
        let utilities = parse_way_details(data).unwrap().utilities;
        let s = Scenery { utilities, ..Default::default() };
        let s: Scenery = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        World::with_map_course(route(), None, 0., Some(&s), &[], true)
    }
    #[test]
    fn only_adjacent_surveyed_supports_can_carry_an_overhead_wire() {
        let line = r#"{"elements":[
         {"id":1,"lat":0.00015,"lon":-0.0002,"tags":{"power":"pole","height":"9 m"}},
         {"id":2,"lat":0.00015,"lon":0.0002,"tags":{"power":"pole"}},
         {"id":3,"lat":0.0,"lon":0.0003,"tags":{"power":"pole"}},
         {"id":4,"lat":0.00015,"lon":0.0002,"tags":{"power":"pole"}},
         {"id":5,"nodes":[1,2],"tags":{"power":"minor_line"},"geometry":[{"lat":0.00015,"lon":-0.0002},{"lat":0.00015,"lon":0.0002}]},
         {"id":6,"nodes":[2,1],"tags":{"power":"minor_line"},"geometry":[{"lat":0.00015,"lon":0.0002},{"lat":0.00015,"lon":-0.0002}]}
        ]}"#;
        let world = replay(line);
        let grid = &world.scene.utilities;
        assert_eq!(grid.poles.values().flatten().count(), 2);
        assert_eq!(grid.wires.values().flatten().count(), 1);
        let &(a, b) = grid.wires.values().flatten().next().unwrap();
        assert_ne!(cell(a.p), cell(b.p));
        assert!(wire(a, b, 0.5)[1] < (a.top + b.top) * 0.5 - 0.5);
        let mut mesh = TriMesh::default();
        for p in [a, b] {
            grid.draw(cell(p.p), |_| 100., &mut mesh);
        }
        assert!(!mesh.positions.is_empty() && mesh.positions.iter().all(|n| n.is_finite()));
        for invalid in [
            line.replace("minor_line", "cable"),
            line.replace("minor_line", "minor_line\",\"location\":\"underground"),
            line.replace("[1,2]", "[1,8]").replace("[2,1]", "[8,1]"),
            line.replace("9 m", "4 m"),
        ] {
            assert!(replay(&invalid).scene.utilities.wires.is_empty());
        }
    }

    #[test]
    fn rural_estimates_need_a_mapped_street_and_stop_at_surveyed_infrastructure() {
        let r = route();
        let geo = |x, z| {
            let (lat, lon) = r.to_lat_lon(x, z);
            [lat, lon]
        };
        let homes: Vec<_> = (0..12)
            .map(|k| {
                let x = k as f64 * 20.;
                Footprint { height: 6.5, use_kind: BuildingUse::Home, ring: vec![geo(x, 28.), geo(x + 10., 28.), geo(x + 10., 38.), geo(x, 38.), geo(x, 28.)], ..Default::default() }
            })
            .collect();
        let mut sc = Scenery { labels: vec![Label { kind: "village".into(), at: geo(0., 0.), name: String::new() }], ..Default::default() };
        let draw = |s: &Scenery| World::with_map_course(r.clone(), None, 0., Some(s), &homes, true).scene.utilities;
        assert!(draw(&sc).poles.is_empty());
        sc.roads.push(Road { kind: RoadKind::Minor, line: vec![geo(-200., 0.), geo(400., 0.)], oneway: false, bicycle: None });
        let grid = draw(&sc);
        assert!(!grid.wires.is_empty());
        assert!(grid.poles.values().flatten().all(|p| p.p.1.abs() > 5.));
        assert!(sc.utilities.is_empty());
        let return_route = Arc::new(build_route("return", &[-0.006, 0.006, -0.006].map(|lon| RawPoint { lat: 0., lon, ele: Some(100.) })).unwrap());
        let repeated = World::with_map_course(return_route, None, 0., Some(&sc), &homes, true);
        let count = |g: &Grid| g.poles.values().flatten().count();
        assert_eq!(count(&grid), count(&repeated.scene.utilities));
        sc.utilities.push(Utility::Line { id: 1, nodes: vec![1, 2], path: vec![geo(-100., 0.), geo(200., 0.)], buried: true });
        assert!(draw(&sc).wires.is_empty());
    }
}
