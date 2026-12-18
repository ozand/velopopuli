//! Ground-level stairs follow the rendered terrain. An incline tag identifies
//! the downhill nosing, never a rise in metres or a change to the GPX.
use super::{linear, on_mesh, roads::Ground, venue, MappedWay, TriMesh, CHUNK};
use crate::gpx::Route;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

type Point = (f64, f64);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Steps {
    count: Option<u16>,
    down: Option<bool>,
    ramp: bool,
    rails: [bool; 2],
}

impl Steps {
    pub(super) fn parse<'a>(highway: &str, tag: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        if highway != "steps" || ["indoor", "bridge", "tunnel"].iter().any(|k| tag(k).is_some_and(|s| s != "no")) || ["layer", "level"].iter().any(|k| tag(k).is_some_and(|s| s != "0")) {
            return None;
        }
        let rail = |key| tag(key).or_else(|| tag("handrail:both")).or_else(|| tag("handrail")) == Some("yes");
        Some(Self {
            count: tag("step_count").and_then(|v| v.parse().ok()).filter(|&n| n > 0),
            down: match tag("incline") {
                Some("up") => Some(false),
                Some("down") => Some(true),
                _ => None,
            },
            ramp: ["ramp", "ramp:bicycle", "ramp:stroller", "ramp:wheelchair"].iter().any(|k| tag(k) == Some("yes")),
            rails: [rail("handrail:left"), rail("handrail:right")],
        })
    }
}

struct Tread {
    a: Point,
    b: Point,
    half: f64,
    detail: Steps,
    start_post: bool,
    end_post: bool,
}

#[derive(Default)]
pub(super) struct Stairs(HashMap<(i32, i32), Vec<Tread>>);

impl Stairs {
    pub fn new(route: &Route, ways: &[MappedWay]) -> Self {
        let mut result = Self::default();
        for way in ways {
            let Some(detail) = way.steps else { continue };
            let mut line: Vec<_> = way.line.iter().map(|p| route.to_local(p[0], p[1])).collect();
            line.dedup_by(|a, b| (a.0 - b.0).hypot(a.1 - b.1) < 0.01);
            let length = |a: Point, b: Point| (a.0 - b.0).hypot(a.1 - b.1);
            let total: f64 = line.windows(2).map(|p| length(p[0], p[1])).sum();
            if !(0.2..=150.).contains(&total) {
                continue;
            }
            // One count per way, including bends. Bound density and malformed tags.
            let count = detail.count.map(f64::from).unwrap_or_else(|| (total / 0.35).round()).clamp(1., (total / 0.14).floor().min(256.)) as usize;
            let half = way.width.unwrap_or(1.8).clamp(1., 6.) * 0.5;
            let mut edges = line.windows(2);
            let mut edge = edges.next().unwrap();
            let mut start = 0.;
            let mut a = line[0];
            for i in 1..=count {
                let at = total * i as f64 / count as f64;
                while at > start + length(edge[0], edge[1]) {
                    let Some(next) = edges.next() else { break };
                    start += length(edge[0], edge[1]);
                    edge = next;
                }
                let t = ((at - start) / length(edge[0], edge[1])).min(1.);
                let b = (edge[0].0 + (edge[1].0 - edge[0].0) * t, edge[0].1 + (edge[1].1 - edge[0].1) * t);
                let key = (((a.0 + b.0) / (2. * CHUNK)).floor() as i32, ((a.1 + b.1) / (2. * CHUNK)).floor() as i32);
                if (0.01..=3.).contains(&length(a, b)) {
                    result.0.entry(key).or_default().push(Tread { a, b, half, detail, start_post: (i - 1) % 4 == 0, end_post: i == count });
                }
                a = b;
            }
        }
        result
    }

    pub fn draw(&self, key: (i32, i32), ground: &Ground<'_>, mesh: &mut TriMesh) {
        let height = |(x, z): Point| on_mesh(ground.h, ground.pad, (x - ground.x0) / ground.cell + ground.m as f64, (z - ground.z0) / ground.cell + ground.m as f64) + 0.065;
        for tread in self.0.get(&key).into_iter().flatten() {
            tread.draw(mesh, height, ground.rider_near);
        }
    }
}

impl Tread {
    fn draw(&self, mesh: &mut TriMesh, height: impl Fn(Point) -> f64, rider_near: &dyn Fn(Point) -> bool) {
        let Self { a, b, half, detail, start_post, end_post } = *self;
        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
        let len = dx.hypot(dz);
        let point = |p: Point, side: f64| {
            let q = (p.0 + side * dz / len, p.1 - side * dx / len);
            [q.0, height(q), q.1]
        };
        let face = |mesh: &mut TriMesh, corners, rgb| mesh.quad(corners, [0., 1., 0.], [linear(rgb); 4]);
        // A generic ramp gives no handedness. Reserve a smooth outer band,
        // keeping rails on the outside of both the ramp and the steps.
        let edge = if detail.ramp { half - (half * 0.9).min(1.15) } else { half };
        if detail.ramp {
            face(mesh, [point(a, edge), point(b, edge), point(b, half), point(a, half)], [0.65, 0.64, 0.61]);
        }
        let mut top = [point(a, -half), point(a, edge), point(b, edge), point(b, -half)];
        let down = detail.down.unwrap_or_else(|| height(a) > height(b));
        let (front, back) = if down { ([3, 2], [0, 1]) } else { ([0, 1], [3, 2]) };
        let [l, r] = front;
        let base = [top[l], top[r]];
        for (f, h) in front.into_iter().zip(back) {
            top[f][1] += (top[h][1] - top[f][1]).clamp(0.012, 0.18);
        }
        face(mesh, top, [0.58, 0.57, 0.55]);
        let sign = if down { 1. } else { -1. };
        mesh.quad([base[0], base[1], top[r], top[l]], [dx * sign, 0., dz * sign], [linear([0.32; 3]); 4]);
        for (side, present) in [half, -half].into_iter().zip(detail.rails) {
            if !present {
                continue;
            }
            let [u, v] = [a, b].map(|p| point(p, side));
            if [u, v].iter().any(|p| rider_near((p[0], p[2]))) {
                continue;
            }
            let metal = [0.31, 0.32, 0.32];
            if start_post {
                venue::post(mesh, u, 0.9, 0.045, metal);
            }
            if end_post {
                venue::post(mesh, v, 0.9, 0.045, metal);
            }
            let [u, v] = [u, v].map(|[x, y, z]| [x, y + 0.9, z]);
            venue::beam(mesh, u, v, 0.045, 0.045, metal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::parse_ways;
    use serde_json::json;

    #[test]
    fn only_ground_steps_get_fixtures_and_counts_apply_to_the_whole_way() {
        let start = RawPoint { lat: 45., lon: 7., ele: Some(100.) };
        let end = RawPoint { lat: 45.003, ..start };
        let route = build_route("stairs", &[start, end]).unwrap();
        let geometry = json!([{"lat":45.0,"lon":7.0},{"lat":45.00002,"lon":7.0},{"lat":45.00005,"lon":7.0}]);
        let tags = json!({"highway":"steps","step_count":"13","incline":"down","handrail":"yes","handrail:left":"no","ramp:bicycle":"yes"});
        let mut elements = vec![json!({"geometry": geometry, "tags": tags})];
        for (k, v) in [("indoor", "yes"), ("bridge", "yes"), ("tunnel", "yes"), ("layer", "-1"), ("highway", "path")] {
            let mut element = elements[0].clone();
            element["tags"][k] = json!(v);
            elements.push(element);
        }
        let mut ways = parse_ways(&json!({"elements":elements}).to_string()).unwrap();
        assert_eq!(ways.iter().filter(|w| w.steps.is_some()).count(), 1);
        let stairs = Stairs::new(&route, &ways);
        assert_eq!(stairs.0.values().map(Vec::len).sum::<usize>(), 13);
        let t = stairs.0.values().flatten().next().unwrap();
        assert!(t.detail.ramp);
        assert_eq!(t.detail.rails, [false, true]);
        assert_eq!(t.detail.down, Some(true));
        ways[0].steps.as_mut().unwrap().count = Some(65535);
        assert!(Stairs::new(&route, &ways).0.values().map(Vec::len).sum::<usize>() < 40);
    }

    #[test]
    fn nosings_follow_incline_without_inventing_a_hill_or_blocking_the_ramp() {
        let mut tread = Tread { a: (0., 0.), b: (0., 0.35), half: 1., start_post: true, end_post: true, detail: Steps { count: Some(1), down: Some(false), ramp: true, rails: [true, false] } };
        let draw = |t: &Tread, near| {
            let mut mesh = TriMesh::default();
            t.draw(&mut mesh, |_| 100., &|_| near);
            mesh
        };
        let up = draw(&tread, true);
        assert_eq!(up.vertices(), 18);
        assert!(up.positions.chunks_exact(3).take(6).all(|p| p[0] >= 0.099 && p[1] == 100.));
        assert!(up.positions.chunks_exact(3).skip(6).all(|p| p[0] <= 0.101 && p[1] <= 100.013));
        assert!(up.positions.chunks_exact(3).skip(12).all(|p| p[2] == 0.));
        tread.detail.down = Some(true);
        let down = draw(&tread, false);
        assert!(down.vertices() > 18);
        assert!(down.positions.chunks_exact(3).skip(12).take(6).all(|p| p[2] == 0.35));
        assert!(down.positions.chunks_exact(3).skip(18).all(|p| p[0] > 0.96));
    }
}
