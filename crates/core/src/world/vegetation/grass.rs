//! Short, irregular fans beside rural roads, rooted in the rendered terrain.
use super::Point;
use crate::world::{height::hash2, linear, pavement, scenery::to_segment, RoadKind, TriMesh, World, CHUNK, OPEN};

const LIMIT: usize = 600;
const SPACING: f64 = 1.0;

const BLADES: usize = 5;

/// Two-sided tapered blades. Tilt and colour vary within each patch.
/// Keep the entire footprint inside a 0.4 m radius.
fn tuft(mesh: &mut TriMesh, (x, z): Point, y: f64, seed: f64, patch: f64) {
    let root = linear([0.24, 0.38, 0.11]);
    let tip = linear([0.48 + 0.26 * patch, 0.68 + 0.10 * seed, 0.19 + 0.18 * patch]);
    let height = 0.32 + 0.38 * seed;
    for k in 0..BLADES {
        let (u, v) = (seed * std::f64::consts::TAU + k as f64 * 2.40).sin_cos();
        let base = |w: f64| [x + 0.10 * u - w * v, y - 0.065, z + 0.10 * v + w * u];
        let spread = 0.18 + 0.05 * k as f64;
        let width = 0.065 + 0.036 * patch;
        let blade = [base(-width), base(width), [x + spread * u, y + height * (1. - 0.12 * k as f64), z + spread * v]];
        for side in [-1., 1.] {
            mesh.triangle(blade, [side * u, 0., side * v], [root, root, tip], [[0.; 2]; 3]);
        }
    }
}

pub(in crate::world) fn draw(world: &World, (cx, cz): (i32, i32), mesh: &mut TriMesh, ground: impl Fn(Point) -> Option<f64>) {
    let (x0, z0) = (cx as f64 * CHUNK, cz as f64 * CHUNK);
    let b = &world.buildings;
    if !b.has_verges(x0, z0, CHUNK) {
        return;
    }
    let scene = &world.scene;
    let strips = scene.roads_in(cx, cz);
    let mut count = 0;
    for s in strips.clone().filter(|s| !s.cap && !s.casing && matches!(s.kind, RoadKind::Main | RoadKind::Minor | RoadKind::Service)) {
        let (a, c) = if s.a < s.b { (s.a, s.b) } else { (s.b, s.a) };
        let (dx, dz) = (c.0 - a.0, c.1 - a.1);
        let len = dx.hypot(dz);
        if len < 0.5 {
            continue;
        }
        let steps = (len / SPACING).ceil() as usize;
        for i in 0..steps {
            let t = (i as f64 + 0.5) / steps as f64;
            let (u, v) = (a.0 + t * dx, a.1 + t * dz);
            for side in [-1., 1.] {
                let seed = hash2((u * 10.) as i32, (v * 10.) as i32 + side as i32);
                let offset = (s.half + 0.78 + seed * 0.94) * side / len;
                let p @ (x, z) = (u + dz * offset, v - dx * offset);
                if !(x0..x0 + CHUNK).contains(&x) || !(z0..z0 + CHUNK).contains(&z) || !b.rural_verge(p) {
                    continue;
                }
                let patch = hash2((x / 6.).floor() as i32, (z / 6.).floor() as i32);
                if patch < 0.15
                    || scene.industrial.at(x, z)
                    || scene.park.at(x, z)
                    || scene.water.at(x, z)
                    || world.water_levels.banks.contains(p)
                    || scene.near_gate(x, z, 2.)
                    || scene.objects.near(p, 1.)
                {
                    continue;
                }
                // Beside the ride only. Exclude both the route ribbon and any
                // attached sidewalk, even when the tile omits those edges.
                let Some(kerb) = scene.beside_route(&world.route, p) else {
                    continue;
                };
                // Keep grass on the passing road rather than following a
                // crossing driveway back through the junction.
                if (dx * kerb.heading.0 + dz * kerb.heading.1).abs() < 0.65 * len {
                    continue;
                }
                let k = kerb.segment;
                if world.field.kinds()[k] != OPEN || world.field.kinds()[k + 1] != OPEN || kerb.d < kerb.half + 0.55 || scene.sidewalks[k..=k + 1].iter().flatten().any(Option::is_some) {
                    continue;
                }
                if strips.clone().any(|road| {
                    let margin = if road.profile_segment.map(|p| p.0) == s.profile_segment.map(|p| p.0) { 0.52 } else { 1.7 };
                    to_segment(p, road.a, road.b) < road.half + margin || (!road.cap && pavement::contains(&road.corners, p))
                }) {
                    continue;
                }
                let Some(y) = ground(p) else { continue };
                if y > world.tree_line || b.near(x, z, 0.5) {
                    continue;
                }
                tuft(mesh, p, y, seed, patch);
                count += 1;
                if count == LIMIT {
                    return;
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
        world::{parse_boundaries, Area, AreaKind, BuildingUse, Footprint, Label, Road, Scenery},
    };
    use std::sync::Arc;

    fn approach(village: bool) -> World {
        let r = Arc::new(build_route("approach", &[7., 7.014].map(|lon| RawPoint { lat: 45., lon, ele: Some(110.) })).unwrap());
        let geo = |x, z| {
            let (lat, lon) = r.to_lat_lon(x, z);
            [lat, lon]
        };
        let rect = |x1, z1, x2, z2| vec![geo(x1, z1), geo(x2, z1), geo(x2, z2), geo(x1, z2), geo(x1, z1)];
        let mut s = Scenery::default();
        if village {
            s.labels.push(Label { kind: "hamlet".into(), name: String::new(), at: geo(0., 900.) });
        }
        let homes: Vec<_> = (0..17)
            .map(|i| {
                let x = i as f64 * 30.;
                Footprint { height: 6.5, use_kind: BuildingUse::Home, ring: rect(x, 27., x + 9., 38.), ..Default::default() }
            })
            .collect();
        for (kind, line) in
            [(RoadKind::Minor, vec![geo(-40., 0.), geo(510., 0.)]), (RoadKind::Service, vec![geo(80., -30.), geo(80., 30.)]), (RoadKind::Footway, vec![geo(195., -30.), geo(195., 30.)])]
        {
            s.roads.push(Road { kind, line, oneway: false, bicycle: None });
        }
        s.areas.push(Area { kind: AreaKind::Water, rings: vec![rect(105., -20., 135., 20.)] });
        let [lat, lon] = geo(160., 4.);
        let gate = serde_json::json!({"elements":[
            {"id":5,"lat":lat,"lon":lon,"tags":{"barrier":"gate","width":"5"}},
            {"id":10,"tags":{"barrier":"fence"},"nodes":[4,5,6],"geometry":[
             {"lat":lat,"lon":lon-0.0002},{"lat":lat,"lon":lon},{"lat":lat,"lon":lon+0.0002}]}]});
        s.boundaries = parse_boundaries(&gate.to_string()).unwrap();
        World::with_map_course(r.clone(), None, 0., Some(&s), &homes, true)
    }

    fn patch(w: &World, cx: i32) -> TriMesh {
        let mut mesh = TriMesh::default();
        draw(w, (cx, 0), &mut mesh, |(x, _)| Some(100. + x * 0.02));
        mesh
    }

    #[test]
    fn grass_is_bounded_and_follows_the_verge_across_chunks() {
        let w = approach(true);
        assert!(patch(&approach(false), 0).positions.is_empty());
        for cx in [0, 1] {
            let m = patch(&w, cx);
            assert_eq!(m.positions, patch(&w, cx).positions);
            assert!((6 * BLADES * 40..=6 * BLADES * LIMIT).contains(&m.vertices()), "{} grass vertices", m.vertices());
            assert!(m.positions.iter().chain(&m.normals).all(|n| n.is_finite()));
            let mut seam = false;
            for t in m.positions.chunks_exact(18 * BLADES) {
                let (x, z) = (t[0] as f64, t[2] as f64);
                seam |= (x - CHUNK).abs() < 10.;
                assert!((100. + x * 0.02 - 0.065 - t[1] as f64).abs() < 0.01);
                for p in t.chunks_exact(3) {
                    assert!((3.3..5.5).contains(&p[2]), "off verge at {p:?}");
                    assert!((p[0] - 80.).abs() > 3. && (p[0] - 195.).abs() > 2., "crossing at {p:?}");
                    assert!(!(106. ..134.).contains(&p[0]));
                    assert!((p[0] - 160.).abs() > 3.8);
                }
                assert!(x >= cx as f64 * CHUNK - 0.4 && x < (cx + 1) as f64 * CHUNK + 0.4 && z > 0.);
            }
            assert!(seam);
        }
    }

    #[test]
    fn no_grass_on_rejected_ground_or_next_to_an_attached_sidewalk() {
        let mut w = approach(true);
        let mut mesh = TriMesh::default();
        draw(&w, (0, 0), &mut mesh, |_| None);
        assert!(mesh.positions.is_empty());
        w.scene.sidewalks.fill([Some(crate::world::Sidewalk { width: 1.8, kerb: 0.1 }); 2]);
        assert!(patch(&w, 0).positions.is_empty());
    }
}
