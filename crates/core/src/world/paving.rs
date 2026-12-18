//! Surfaces beside the street network. Area boundaries are never ride candidates.
use super::buildings::{inside, signed_area, triangulate};
use super::roads::Ground;
use super::scenery::{crossing, nearest_on_segment, to_segment};
use super::surface::{at_grade, Element};
use super::{RoadKind, Scene, Surface, TriMesh, CHUNK};
use crate::gpx::Route;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

type Point = (f64, f64);
type Cell = (i32, i32);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Paving {
    id: u64,
    line: Vec<[f64; 2]>,
    kind: Kind,
}

impl Paving {
    pub fn key(&self) -> (u64, bool) {
        (self.id, self.line.len() == 1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Kind {
    Apron(RoadKind),
    Edge { height: f64, tactile: bool, crossing: bool },
}

fn height(text: &str) -> Option<f64> {
    let v = text.trim();
    let m = if let Some(cm) = v.strip_suffix("cm") { cm.trim().parse::<f64>().ok()? / 100. } else { v.strip_suffix('m').unwrap_or(v).trim().parse().ok()? };
    (0.0..=0.3).contains(&m).then_some(m)
}

pub(super) fn parse(e: &Element) -> Option<Paving> {
    let tag = |key: &str| e.tags.get(key).map(String::as_str);
    if !at_grade(&tag) || tag("indoor").is_some_and(|v| v != "no") || tag("level").is_some_and(|v| v != "0") {
        return None;
    }
    let kind = if let Some(area) = tag("area:highway") {
        let road = match area {
            "primary" | "secondary" | "tertiary" | "trunk" | "motorway" => RoadKind::Main,
            "residential" | "unclassified" | "living_street" | "service" => RoadKind::Service,
            "footway" | "pedestrian" | "cycleway" | "path" => RoadKind::Footway,
            _ => return None,
        };
        let colour = match tag("surface") {
            Some(s) => match Surface::from_osm(s)? {
                Surface::Concrete | Surface::Cobbles => RoadKind::Footway,
                Surface::Asphalt => RoadKind::Service,
                _ => return None,
            },
            None if area == "path" => return None,
            None => road,
        };
        if !(4..=513).contains(&e.geometry.len()) || tag("area") == Some("no") {
            return None;
        }
        Kind::Apron(colour)
    } else {
        let crossing = tag("highway") == Some("crossing");
        let tactile = tag("tactile_paving") == Some("yes");
        if tag("barrier") != Some("kerb") && !(e.lat.is_some() && (tag("kerb").is_some() || crossing && tactile)) {
            return None;
        }
        let explicit = tag("kerb:height").or_else(|| tag("height").filter(|_| tag("barrier") == Some("kerb"))).and_then(height);
        let height = match tag("kerb") {
            Some("flush" | "no") => 0.,
            Some("lowered") => explicit.unwrap_or(0.03).min(0.05),
            Some("raised") => explicit.unwrap_or(0.12),
            _ if crossing || tactile => explicit.unwrap_or(0.),
            // Unknown kerb type is not evidence that a continuous edge is flush.
            _ => explicit?,
        };
        Kind::Edge { height, tactile, crossing }
    };
    let line: Vec<_> = e.lat.zip(e.lon).map(|p| [p.0, p.1]).into_iter().chain(e.geometry.iter().map(|p| [p.lat, p.lon])).collect();
    if line.is_empty() || matches!(kind, Kind::Apron(_)) && line.first() != line.last() {
        return None;
    }
    Some(Paving { id: e.id?, line, kind })
}

fn cell((x, z): Point) -> Cell {
    ((x / CHUNK).floor() as i32, (z / CHUNK).floor() as i32)
}

struct Edge {
    at: Point,
    outward: Point,
    width: f64,
    height: f64,
    tactile: bool,
}

#[derive(Default)]
pub(super) struct PavingMap {
    areas: HashMap<Cell, Vec<([Point; 3], RoadKind)>>,
    edges: HashMap<Cell, Vec<Edge>>,
}

impl PavingMap {
    pub fn new(route: &Route, scene: &Scene, features: &[Paving]) -> Self {
        let mut map = Self::default();
        for feature in features {
            let line: Vec<_> = feature.line.iter().map(|p| route.to_local(p[0], p[1])).collect();
            match feature.kind {
                Kind::Apron(kind) => map.apron(line, kind),
                Kind::Edge { height, tactile, crossing } => {
                    if line.len() > 4096 {
                        continue;
                    }
                    let mut add = |at: Point, width: f64| {
                        let (x, z) = cell(at);
                        let Some((_, s)) = scene
                            .roads_in(x, z)
                            .filter(|s| !s.cap && !s.casing && matches!(s.kind, RoadKind::Main | RoadKind::Minor | RoadKind::Major | RoadKind::Service))
                            .map(|s| ((to_segment(at, s.a, s.b) - if crossing { 0. } else { s.half }).abs(), s))
                            .filter(|(distance, _)| *distance <= 1.5)
                            .min_by(|a, b| a.0.total_cmp(&b.0))
                        else {
                            return;
                        };
                        let foot = nearest_on_segment(at, s.a, s.b);
                        let (dx, dz) = (s.b.0 - s.a.0, s.b.1 - s.a.1);
                        let len = dx.hypot(dz).max(1e-6);
                        let normal = (dz / len, -dx / len);
                        if ((at.0 - foot.0) * dx + (at.1 - foot.1) * dz).abs() > 0.6 * len {
                            return;
                        }
                        let side = ((at.0 - foot.0) * normal.0 + (at.1 - foot.1) * normal.1).signum();
                        // A centreline crossing refers to both street edges. Never place a kerb in a lane.
                        for sign in [-1., 1.] {
                            if !crossing && sign != side {
                                continue;
                            }
                            let outward = (normal.0 * sign, normal.1 * sign);
                            let at = (foot.0 + s.half * outward.0, foot.1 + s.half * outward.1);
                            if scene.roads_in(x, z).any(|r| !r.cap && !r.casing && !r.kind.is_rail() && !r.kind.is_path() && to_segment(at, r.a, r.b) < r.half - 0.1) {
                                continue;
                            }
                            map.edges.entry(cell(at)).or_default().push(Edge { at, outward, width, height, tactile });
                        }
                    };
                    if line.len() == 1 {
                        add(line[0], 1.2);
                    }
                    for pair in line.windows(2) {
                        let (a, b) = (pair[0], pair[1]);
                        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
                        let len = dx.hypot(dz);
                        if !(0.05..=500.).contains(&len) {
                            continue;
                        }
                        let n = len.ceil() as usize;
                        for i in 0..n {
                            let t = (i as f64 + 0.5) / n as f64;
                            add((a.0 + t * dx, a.1 + t * dz), len / n as f64);
                        }
                    }
                }
            }
        }
        map
    }

    fn apron(&mut self, mut ring: Vec<Point>, kind: RoadKind) {
        if ring.len() < 4 || ring.first() != ring.last() {
            return;
        }
        // A malformed sliver spanning continents must not allocate a huge chunk grid.
        if ring.iter().any(|p| (p.0 - ring[0].0).hypot(p.1 - ring[0].1) > 1500.) {
            return;
        }
        let area = signed_area(&ring);
        if !(0.1..=100_000.).contains(&area.abs()) {
            return;
        }
        // The building triangulator tolerates incomplete outlines. Reject crossing boundaries first.
        for (i, p) in ring.windows(2).enumerate() {
            if ring.windows(2).enumerate().skip(i + 2).any(|(j, q)| !(i == 0 && j == ring.len() - 2) && crossing(p[0], p[1], q[0], q[1]).is_some()) {
                return;
            }
        }
        ring.pop();
        if area < 0. {
            ring.reverse();
        }
        for idx in triangulate(&ring) {
            let triangle = idx.map(|i| ring[i]);
            let cells = triangle.map(cell);
            let span = |a: [i32; 3]| *a.iter().min().unwrap()..=*a.iter().max().unwrap();
            for x in span(cells.map(|c| c.0)) {
                for z in span(cells.map(|c| c.1)) {
                    self.areas.entry((x, z)).or_default().push((triangle, kind));
                }
            }
        }
    }

    pub fn contains(&self, at: Point) -> bool {
        self.areas.get(&cell(at)).is_some_and(|areas| areas.iter().any(|(t, _)| inside(t, at.0, at.1)))
    }

    pub fn kerb_at(&self, at: Point, reach: f64) -> Option<f64> {
        if self.edges.is_empty() {
            return None;
        }
        let (x, z) = cell((at.0 - reach, at.1 - reach));
        let (u, v) = cell((at.0 + reach, at.1 + reach));
        // A dropped node must interrupt any continuous raised kerb at the same spot.
        (x..=u).flat_map(|i| (z..=v).filter_map(move |j| self.edges.get(&(i, j)))).flatten().filter(|e| (e.at.0 - at.0).hypot(e.at.1 - at.1) <= reach).map(|e| e.height).min_by(f64::total_cmp)
    }

    pub fn draw(&self, world: &super::World, key: Cell, ground: &Ground<'_>, roads: &mut TriMesh, solid: &mut TriMesh) {
        for &(t, kind) in self.areas.get(&key).into_iter().flatten() {
            ground.lay_apron(roads, t, kind);
        }
        for e in self.edges.get(&key).into_iter().flatten() {
            if (ground.rider_near)(e.at) {
                continue;
            }
            let (x, z) = e.at;
            let (u, v) = ((x - ground.x0) / ground.cell + ground.m as f64, (z - ground.z0) / ground.cell + ground.m as f64);
            let k = (v as usize) * ground.pad + u as usize;
            if ground.trench[k] || ground.wet[k] {
                continue;
            }
            let (nx, nz) = e.outward;
            let y = world.profiled_pavement_at((x - 0.1 * nx, z - 0.1 * nz)).unwrap_or_else(|| super::on_mesh(ground.h, ground.pad, u, v) + 0.05);
            let h = self.kerb_at(e.at, 1.).unwrap_or(e.height);
            let corner = |side: f64, offset: f64, up: f64| [x + nx * offset - nz * side, y + up, z + nz * offset + nx * side];
            let w = e.width * 0.5;
            if h > 0. {
                solid.quad([corner(-w, 0., 0.), corner(w, 0., 0.), corner(w, 0., h), corner(-w, 0., h)], [-nx, 0., -nz], [[0.19; 3]; 4]);
                solid.quad([corner(-w, 0., h), corner(w, 0., h), corner(w, 0.15, h), corner(-w, 0.15, h)], [0., 1., 0.], [[0.30; 3]; 4]);
            }
            if e.tactile {
                solid.quad([corner(-w, 0.16, h + 0.025), corner(w, 0.16, h + 0.025), corner(w, 0.65, h + 0.025), corner(-w, 0.65, h + 0.025)], [0., 1., 0.], [[0.82, 0.56, 0.1]; 4]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::{parse_way_details, Road, Scenery, World};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn only_closed_ground_aprons_are_filled_and_outlines_are_not_routes() {
        let a = json!({"lat":45.0,"lon":7.0});
        let b = json!({"lat":45.001,"lon":7.0});
        let c = json!({"lat":45.001,"lon":7.001});
        let data = parse_way_details(
            &json!({"elements":[
                {"id":1,"tags":{"area:highway":"service","highway":"service","surface":"asphalt"},"geometry":[a,b,c,a]},
                {"id":2,"tags":{"area:highway":"primary","bridge":"yes"},"geometry":[a,b,c,a]},
                {"id":3,"tags":{"area:highway":"residential","layer":"-1"},"geometry":[a,b,c,a]},
                {"id":4,"tags":{"area:highway":"service","surface":"grass"},"geometry":[a,b,c,a]},
                {"id":5,"tags":{"area:highway":"service"},"geometry":[a,b,c,b]},
                {"id":6,"tags":{"area:highway":"traffic_island"},"geometry":[a,b,c,a]}
            ]})
            .to_string(),
        )
        .unwrap();
        assert_eq!(data.paving.len(), 1);
        assert!(data.roads.is_empty());
        let mut map = PavingMap::default();
        map.apron(vec![(0., 0.), (10., 10.), (10., 0.), (0., 15.), (0., 0.)], RoadKind::Main);
        assert!(map.areas.is_empty());
        map.apron(vec![(230., 10.), (230., 20.), (235., 20.), (235., 15.), (250., 15.), (250., 10.), (230., 10.)], RoadKind::Service);
        assert!(map.contains((231., 18.)) && map.contains((246., 12.)));
        assert!(!map.contains((240., 18.)));
    }

    #[test]
    fn apron_mesh_uses_exact_footprint_across_a_chunk_seam() {
        let route = Arc::new(build_route("apron", &[45., 45.003].map(|lat| RawPoint { lat, lon: 7., ele: Some(20.) })).unwrap());
        let line = [(230., 10.), (250., 10.), (250., 20.), (230., 20.), (230., 10.)]
            .map(|(x, z)| {
                let (lat, lon) = route.to_lat_lon(x, z);
                [lat, lon]
            })
            .to_vec();
        let scenery = Scenery { paving: vec![Paving { id: 1, line, kind: Kind::Apron(RoadKind::Service) }], ..Default::default() };
        let world = World::with_map_course(route, None, 0., Some(&scenery), &[], true);
        for cx in [0, 1] {
            let mesh = world.chunk(cx, 0).roads;
            let area: f64 = mesh.positions.chunks_exact(9).map(|p| signed_area(&[(p[0] as f64, p[2] as f64), (p[3] as f64, p[5] as f64), (p[6] as f64, p[8] as f64)]).abs()).sum();
            assert!((area - 100.).abs() < 0.01, "{area}");
        }
    }

    #[test]
    fn lowered_and_flush_nodes_interrupt_raised_kerbs_and_keep_tactile_cues() {
        let route = Arc::new(build_route("test", &[45., 45.003].map(|lat| RawPoint { lat, lon: 7., ele: Some(20.) })).unwrap());
        let local = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let line = vec![local(25., -100.), local(25., 100.)];
        let node = |id, z, kerb, h| {
            let [lat, lon] = local(28., z);
            json!({"id":id,"lat":lat,"lon":lon,"tags":{"barrier":"kerb","kerb":kerb,"kerb:height":h,"tactile_paving":"yes"}})
        };
        let d = parse_way_details(&json!({"elements":[node(1,10.,"raised","14 cm"),node(2,20.,"lowered","0.02"),node(3,30.,"flush","0.2"),node(4,40.,"raised","50")]}).to_string()).unwrap();
        let scenery = Scenery { roads: vec![Road { kind: RoadKind::Minor, oneway: false, bicycle: None, line }], paving: d.paving, ..Default::default() };
        let world = World::with_map_course(route, None, 0., Some(&scenery), &[], true);
        let map = &world.scene.paving;
        for (z, h) in [(10., 0.14), (20., 0.02), (30., 0.), (40., 0.12)] {
            assert_eq!(map.kerb_at((28., z), 1.), Some(h));
        }
        let mesh = world.chunk(0, 0).buildings;
        assert!(mesh.colors.chunks_exact(3).any(|c| c == [0.82, 0.56, 0.1]));
    }
}
