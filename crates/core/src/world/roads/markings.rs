//! Lane symbols are anchored in OSM travel direction. Tile chains can run in
//! either direction, so use them only for the final pavement position and grade.
use super::{Ground, Point, Street, TriMesh, BLANK, PAINT};
use crate::gpx::Route;
use crate::world::scenery::{nearest_on_segment, to_segment};
use crate::world::surface::LanePaint;
use crate::world::{InfrastructureKind, Scenery, CHUNK};
use std::collections::HashMap;

type Pos = (f64, f64);

#[derive(Clone, Copy)]
enum Symbol {
    Approach { heading: Pos, paint: LanePaint, reverse: bool, turns: bool },
    Refuge,
}

#[derive(Default)]
pub(crate) struct RoadMarks(HashMap<(i32, i32), Vec<(Pos, Symbol)>>);

fn station(line: &[Pos], mut distance: f64) -> Option<(Pos, Pos)> {
    for pair in line.windows(2) {
        let ((x, z), (u, v)) = (pair[0], pair[1]);
        let length = (u - x).hypot(v - z);
        if length > 1e-6 && distance <= length {
            let heading = ((u - x) / length, (v - z) / length);
            return Some(((x + distance * heading.0, z + distance * heading.1), heading));
        }
        distance -= length;
    }
    None
}

impl RoadMarks {
    pub(crate) fn new(route: &Route, scenery: &Scenery) -> Self {
        let local = |line: &[[f64; 2]]| line.iter().map(|p| route.to_local(p[0], p[1])).collect::<Vec<_>>();
        let length = |line: &[Pos]| line.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum::<f64>();
        let mut marks = Self::default();
        for way in &scenery.ways {
            let Some(paint) = way.street.and_then(|s| s.paint) else { continue };
            if !(1..=8).contains(&(u16::from(paint.forward) + u16::from(paint.backward))) {
                continue;
            }
            let line = local(&way.line);
            let len = length(&line);
            if len < 7. {
                continue;
            }
            for reverse in [false, true] {
                let lanes = flags(&paint, reverse);
                if lanes.iter().all(|&f| f == 0) {
                    continue;
                }
                let bus = lanes.iter().any(|f| f & LanePaint::BUS != 0);
                let mut setback = (len * 0.5).min(14.);
                let mut turns = true;
                while setback <= len - 3. {
                    let Some((at, heading)) = station(&line, if reverse { setback } else { len - setback }) else { break };
                    marks.add(at, Symbol::Approach { heading, paint, reverse, turns });
                    if !bus {
                        break;
                    }
                    turns = false;
                    setback += 55.;
                }
            }
        }
        for item in &scenery.infrastructure {
            if item.kind != InfrastructureKind::CrossingIsland || item.layer != 0 {
                continue;
            }
            let line = local(&item.line);
            if let Some(at) = if line.len() == 1 { Some(line[0]) } else { station(&line, length(&line) * 0.5).map(|s| s.0) } {
                marks.add(at, Symbol::Refuge);
            }
        }
        marks
    }

    fn add(&mut self, at: Pos, symbol: Symbol) {
        let span = |v: f64| ((v - 18.) / CHUNK).floor() as i32..=((v + 18.) / CHUNK).floor() as i32;
        for x in span(at.0) {
            for z in span(at.1) {
                self.0.entry((x, z)).or_default().push((at, symbol));
            }
        }
    }

    pub(super) fn draw(&self, ground: &Ground<'_>, mesh: &mut TriMesh, streets: &[Street<'_>]) {
        let key = ((ground.x0 / CHUNK).round() as i32, (ground.z0 / CHUNK).round() as i32);
        for &(at, symbol) in self.0.get(&key).into_iter().flatten() {
            let candidates = streets.iter().map(|s| s.strip).filter(|s| !s.casing && s.profile_segment.is_some() && s.half >= 1.0);
            let Some((_, strip, axis)) = candidates
                .filter_map(|s| {
                    let d = to_segment(at, s.a, s.b);
                    if d > 2.0 {
                        return None;
                    }
                    let dx = s.b.0 - s.a.0;
                    let dz = s.b.1 - s.a.1;
                    let len = dx.hypot(dz);
                    if len < 1e-6 {
                        return None;
                    }
                    let mut axis = (dx / len, dz / len);
                    match symbol {
                        Symbol::Approach { heading, paint, reverse, .. } => {
                            if s.lanes != Some(paint.forward + paint.backward) {
                                return None;
                            }
                            let dot = axis.0 * heading.0 + axis.1 * heading.1;
                            if dot.abs() < 0.90 {
                                return None;
                            }
                            if (dot < 0.) != reverse {
                                axis = (-axis.0, -axis.1);
                            }
                        }
                        Symbol::Refuge if s.oneway || s.half < 3.1 || s.lanes.is_some_and(|n| !n.is_multiple_of(2)) => return None,
                        _ => {}
                    }
                    Some((d, s, axis))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
            else {
                continue;
            };
            let centre = nearest_on_segment(at, strip.a, strip.b);
            let line = strip.profile_segment.unwrap().0;
            // At a bend either strip can win the nearest-point tie. Use the
            // road direction across both kerb noses to check rider clearance.
            let axis = if matches!(symbol, Symbol::Refuge) {
                let on_road = |along: f64| {
                    let target = (centre.0 + along * axis.0, centre.1 + along * axis.1);
                    let distance = |p: &Pos| (p.0 - target.0).hypot(p.1 - target.1);
                    streets
                        .iter()
                        .map(|s| s.strip)
                        .filter(|s| !s.casing && s.profile_segment.is_some_and(|p| p.0 == line))
                        .map(|s| nearest_on_segment(target, s.a, s.b))
                        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
                        .unwrap_or(centre)
                };
                let (a, b) = (on_road(-3.8), on_road(3.8));
                let (dx, dz) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dz);
                if len < 1e-6 {
                    continue;
                }
                (dx / len, dz / len)
            } else {
                axis
            };
            let position = |side: f64, along: f64| (centre.0 + along * axis.0 - side * axis.1, centre.1 + along * axis.1 + side * axis.0);
            // Split each symbol only at the supporting road's edges. Adjacent
            // roads and perpendicular approaches cannot receive leaked paint.
            let mut draw = |poly: &[Pos], colour: [f32; 3], lifts: &[f64]| {
                let polygon: Vec<Point> = poly
                    .iter()
                    .enumerate()
                    .map(|(i, &(x, y))| {
                        let (x, z) = position(x, y);
                        // The blank panel has no texture variation. Carry kerb
                        // height in V so clipping interpolates it across seams.
                        [x, z, BLANK, lifts.get(i).copied().unwrap_or_default()]
                    })
                    .collect();
                for street in streets.iter().filter(|s| !s.strip.casing && s.strip.profile_segment.is_some_and(|p| p.0 == line) && s.overlaps(&polygon)) {
                    let piece = street.split(polygon.clone(), None);
                    if piece.len() < 3 {
                        continue;
                    }
                    if let Some(mut grade) = ground.grade(street.strip) {
                        grade.support = false;
                        let start = mesh.positions.len();
                        ground.drape(mesh, &piece, colour, false, Some(&grade));
                        if !lifts.is_empty() {
                            for (v, uv) in mesh.positions[start..].chunks_exact_mut(3).zip(mesh.uvs[start / 3 * 2..].chunks_exact_mut(2)) {
                                v[1] += uv[1];
                                uv[1] = 0.;
                            }
                        }
                    }
                }
            };
            let white = PAINT.map(|v| v.powf(2.2) as f32);
            match symbol {
                Symbol::Approach { paint, reverse, turns, .. } => {
                    let width = 2. * strip.half / f64::from(paint.forward + paint.backward);
                    if width < 1.8 {
                        continue;
                    }
                    for (i, &flag) in flags(&paint, reverse).iter().enumerate() {
                        let shift = lane_offset(paint, reverse, i, ground.left_traffic) * width;
                        let mut glyph = |poly: &[Pos], colour| draw(&poly.iter().map(|&(x, y)| (shift + x, y)).collect::<Vec<_>>(), colour, &[]);
                        if flag & LanePaint::BUS != 0 {
                            bus_lane(&mut glyph, width, white);
                        }
                        if turns && flag & (LanePaint::LEFT | LanePaint::THROUGH | LanePaint::RIGHT) != 0 {
                            arrow(&mut glyph, flag, white);
                        }
                    }
                }
                Symbol::Refuge => {
                    // Two kerb noses leave a 3.6 m level pedestrian passage.
                    for sign in [-1., 1.] {
                        if [1.8, 2.8, 3.8].iter().any(|d| (ground.rider_near)(position(0., sign * d))) {
                            continue;
                        }
                        let outline = |w: f64, end: f64| [(-w, sign * end), (w, sign * end), (w, sign * 3.1), (0., sign * (3.25 + w)), (-w, sign * 3.1)];
                        let (edge, top) = (outline(0.64, 1.8), outline(0.48, 1.96));
                        for i in 0..5 {
                            let j = (i + 1) % 5;
                            draw(&[edge[i], edge[j], top[j], top[i]], white, &[0., 0., 0.09, 0.09]);
                        }
                        draw(&top, [0.38, 0.36, 0.32], &[0.09; 5]);
                    }
                }
            }
        }
    }
}

fn flags(paint: &LanePaint, reverse: bool) -> &[u8] {
    let n = paint.forward as usize;
    if reverse {
        &paint.flags[n..n + paint.backward as usize]
    } else {
        &paint.flags[..n]
    }
}

fn lane_offset(paint: LanePaint, reverse: bool, i: usize, left_traffic: bool) -> f64 {
    let count = flags(&paint, reverse).len() as f64;
    let other = flags(&paint, !reverse).len() as f64;
    i as f64 + 0.5 - count * 0.5 + if left_traffic { -other * 0.5 } else { other * 0.5 }
}

// Short reserved-lane panel and a language-independent bus pictogram.
fn bus_lane(draw: &mut impl FnMut(&[Pos], [f32; 3]), width: f64, white: [f32; 3]) {
    let w = width * 0.43;
    draw(&[(-w, -3.), (w, -3.), (w, -0.6), (-w, -0.6)], [0.35, 0.07, 0.045]);
    let dark = [0.06, 0.06, 0.06];
    draw(&[(-0.54, -2.4), (0.54, -2.4), (0.54, -1.15), (-0.54, -1.15)], white);
    draw(&[(-0.42, -1.94), (0.42, -1.94), (0.42, -1.3), (-0.42, -1.3)], dark);
    for x in [-0.36, 0.36] {
        draw(&[(x - 0.09, -2.62), (x + 0.09, -2.62), (x + 0.09, -2.4), (x - 0.09, -2.4)], white);
        draw(&[(x - 0.08, -2.25), (x + 0.08, -2.25), (x + 0.08, -2.09), (x - 0.08, -2.09)], dark);
    }
}

fn arrow(draw: &mut impl FnMut(&[Pos], [f32; 3]), flags: u8, white: [f32; 3]) {
    let base = if flags & LanePaint::BUS != 0 { -0.4 } else { -2. };
    draw(&[(-0.11, base), (0.11, base), (0.11, 0.65), (-0.11, 0.65)], white);
    if flags & LanePaint::THROUGH != 0 {
        draw(&[(-0.11, 0.6), (0.11, 0.6), (0.11, 1.45), (-0.11, 1.45)], white);
        draw(&[(-0.43, 1.35), (0.43, 1.35), (0., 2.55)], white);
    }
    for (bit, sign) in [(LanePaint::LEFT, -1.), (LanePaint::RIGHT, 1.)] {
        if flags & bit != 0 {
            draw(&[(0., 0.43), (0.40 * sign, 0.43), (0.40 * sign, 0.65), (0., 0.65)], white);
            draw(&[(0.31 * sign, 0.04), (0.31 * sign, 1.04), (0.85 * sign, 0.54)], white);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::parse_way_details;
    use serde_json::json;

    fn paint(tags: serde_json::Value) -> Option<LanePaint> {
        let mut tags = tags;
        tags["highway"] = json!("primary");
        let data = json!({"elements":[{"tags":tags,"geometry":[{"lat":0.0,"lon":0.0},{"lat":0.0,"lon":0.01}]}]});
        parse_way_details(&data.to_string()).unwrap().roads[0].street.and_then(|s| s.paint)
    }

    #[test]
    fn arrow_order_follows_each_direction_independently() {
        let p = paint(json!({"lanes":"3","lanes:forward":"1","turn:lanes:forward":"through;right","turn:lanes:backward":"left|through","psv:lanes:backward":"|designated"})).unwrap();
        assert_eq!(flags(&p, false), [LanePaint::THROUGH | LanePaint::RIGHT]);
        assert_eq!(flags(&p, true), [LanePaint::LEFT, LanePaint::THROUGH | LanePaint::BUS]);
        assert_eq!(lane_offset(p, false, 0, false), 1.);
        assert_eq!(lane_offset(p, false, 0, true), -1.);
        assert_eq!(lane_offset(p, true, 1, false), 1.);
        let reverse = paint(json!({"oneway":"-1","lanes":"2","turn:lanes":"through|right","bus:lanes":"designated|"})).unwrap();
        assert_eq!(flags(&reverse, true), [LanePaint::THROUGH | LanePaint::BUS, LanePaint::RIGHT]);
        assert!(flags(&reverse, false).is_empty());
    }

    #[test]
    fn ambiguous_and_conflicting_tags_do_not_create_arrows_or_bus_lanes() {
        for tags in [
            json!({"lanes":"2"}),
            json!({"oneway":"yes","lanes":"2","turn:lanes":"left|through|right"}),
            json!({"lanes":"4","lanes:forward":"2","lanes:backward":"3","turn:lanes:forward":"through|right"}),
            json!({"lanes":"2","oneway":"yes","lanes:psv":"1"}),
            json!({"lanes":"2","oneway":"yes","psv:lanes":"designated|","lanes:psv":"2"}),
            json!({"oneway":"yes","lanes":"2","turn:lanes":"left|through","bridge":"yes"}),
            json!({"oneway":"yes","lanes":"2","turn:lanes":"left|through","lane_markings":"no"}),
        ] {
            assert_eq!(paint(tags), None);
        }
    }

    #[test]
    fn paint_uses_the_matching_street_grade_and_keeps_the_rider_and_crossing_clear() {
        use crate::world::scenery::RoadStrip;
        use crate::world::{RoadKind, CELLS};
        let strip = RoadStrip {
            a: (10., 30.),
            b: (10., 0.),
            corners: [(6., 30.), (14., 30.), (14., 0.), (6., 0.)],
            along: (0., 30.),
            half: 4.,
            kind: RoadKind::Main,
            steel: false,
            joins: false,
            oneway: false,
            lanes: Some(2),
            appearance: Default::default(),
            profile_segment: Some((0, 0)),
            casing: false,
            cap: false,
        };
        let row = CELLS + 1;
        let ground = Ground {
            x0: 0.,
            z0: 0.,
            cell: 10.,
            m: 0,
            pad: row,
            h: &vec![90.; row * row],
            normals: &[0., 1., 0.].repeat(row * row),
            wet: &vec![false; row * row],
            trench: &vec![false; row * row],
            route: &|_| None,
            profile: &|_, (_, z)| Some(100. + z * 0.02),
            on_apron: &|_| false,
            verge_limit: &|_, _, _| None,
            covered_edge: &|_, _| false,
            road_ride: true,
            left_traffic: false,
            rider_near: &|_| false,
        };
        let streets = [Street { strip: &strip, bounds: [6., 14., 0., 30.] }];
        let render = |symbol, ground: &Ground<'_>| {
            let mut marks = RoadMarks::default();
            marks.add((10., 15.), symbol);
            let mut mesh = TriMesh::default();
            marks.draw(ground, &mut mesh, &streets);
            mesh.positions
        };
        let p = paint(json!({"lanes":"2","turn:lanes:forward":"through","turn:lanes:backward":"left"})).unwrap();
        for reverse in [false, true] {
            let paint = render(Symbol::Approach { heading: (0., 1.), paint: p, reverse, turns: true }, &ground);
            assert!(!paint.is_empty());
            for v in paint.chunks_exact(3) {
                assert_eq!(v[0] > 10., reverse);
                assert!((v[1] - 100. - v[2] * 0.02).abs() < 1e-4);
            }
        }
        let other = render(Symbol::Approach { heading: (1., 0.), paint: p, reverse: false, turns: true }, &ground);
        assert!(other.is_empty());
        let refuge = render(Symbol::Refuge, &ground);
        assert!(!refuge.is_empty());
        let rise = |p: &[f32]| p[1] - 100. - 0.02 * p[2];
        assert!(refuge.chunks_exact(3).any(|p| rise(p).abs() < 1e-4));
        assert!(refuge.chunks_exact(3).any(|p| (rise(p) - 0.09).abs() < 1e-4));
        assert!(refuge.chunks_exact(3).all(|p| (p[2] - 15.).abs() > 1.79));
        assert!(render(Symbol::Refuge, &Ground { rider_near: &|_| true, ..ground }).is_empty());
    }

    // Great Marlborough Street, London. © OpenStreetMap contributors (ODbL).
    // https://www.openstreetmap.org/node/1947324488 and https://www.openstreetmap.org/way/240343183
    // Overpass France snapshot 2026-12-17T22:34:03Z, relevant tags and original way vertices.
    // The node records presence, not the kerb outline. The 3.6 m gap and 9 cm kerb
    // are rendering defaults. Use flat terrain and the same way for the tile centreline.
    #[test]
    fn great_marlborough_refuge_requires_positive_evidence_and_leaves_a_passage() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::{Road, World};
        use std::sync::Arc;

        let line = [
            [51.5139127, -0.1405439],
            [51.5140159, -0.1402203],
            [51.5140984, -0.1399285],
            [51.5141723, -0.1396462],
            [51.5141989, -0.1395365],
            [51.5142380, -0.1393883],
            [51.5144698, -0.1385631],
            [51.5146708, -0.1378011],
            [51.5146978, -0.1376989],
            [51.5148315, -0.1371919],
        ];
        let raw = line.map(|[lat, lon]| RawPoint { lat, lon, ele: Some(20.) });
        let route = Arc::new(build_route("Great Marlborough Street", &raw).unwrap());
        let local = |i: usize| route.to_local(line[i][0], line[i][1]);
        let (a, centre, b) = (local(1), local(2), local(3));
        let geometry = line.map(|[lat, lon]| json!({"lat":lat,"lon":lon}));
        let render = |island: Option<&str>| {
            let mut tags = json!({"highway":"crossing","crossing":"uncontrolled","crossing:markings":"zebra","crossing_ref":"zebra","tactile_paving":"yes"});
            if let Some(value) = island {
                tags["crossing:island"] = json!(value);
            }
            let response = json!({"elements":[
                {"type":"node","id":1947324488,"lat":line[2][0],"lon":line[2][1],"tags":tags},
                {"type":"way","id":240343183,"tags":{"highway":"tertiary","lanes":"2","surface":"asphalt"},"geometry":geometry}
            ]});
            let detail = parse_way_details(&response.to_string()).unwrap();
            let road = &detail.roads[0];
            let street = Road { kind: crate::world::mvt::road_kind(&road.highway, false, false).unwrap(), oneway: false, bicycle: None, line: road.line.clone() };
            let scenery = Scenery { roads: vec![street], ways: detail.roads, infrastructure: detail.infrastructure, ..Default::default() };
            let world = World::with_map_course(route.clone(), None, 0., Some(&scenery), &[], true).with_left_traffic(true);
            world.chunk((centre.0 / CHUNK).floor() as i32, (centre.1 / CHUNK).floor() as i32).roads
        };
        let plain = render(None);
        assert!(!plain.positions.is_empty());
        assert_eq!(render(Some("no")).positions, plain.positions);
        let marked = render(Some("yes"));
        let extra = marked.positions.strip_prefix(plain.positions.as_slice()).expect("the carriageway itself must not change");
        assert!(!extra.is_empty(), "positive crossing:island must add a refuge to the rendered mesh");
        let (dx, dz) = (b.0 - a.0, b.1 - a.1);
        let mut sides = [false; 2];
        for triangle in extra.chunks_exact(9) {
            let mut side = None;
            for v in triangle.chunks_exact(3) {
                let p = (f64::from(v[0]), f64::from(v[2]));
                let along = ((p.0 - centre.0) * dx + (p.1 - centre.1) * dz) / dx.hypot(dz);
                assert!(along.abs() >= 1.75 && along.abs() <= 4.0, "kerb inside passage or displaced from crossing at {p:?}");
                assert!(to_segment(p, a, centre).min(to_segment(p, centre, b)) < 0.85, "refuge outside the central strip at {p:?}");
                assert_eq!(*side.get_or_insert(along > 0.), along > 0., "triangle spans the crossing");
                sides[usize::from(along > 0.)] = true;
            }
        }
        assert_eq!(sides, [true, true]);
    }

    #[test]
    fn crossing_islands_use_only_explicit_ground_nodes_and_ways() {
        let data = json!({"elements":[
            {"lat":1.0,"lon":2.0,"tags":{"highway":"crossing","crossing:island":"yes"}},
            {"lat":1.0,"lon":2.1,"tags":{"highway":"crossing","crossing:island":"no"}},
            {"lat":1.0,"lon":2.2,"tags":{"highway":"crossing","crossing:island":"yes","layer":"-1"}},
            {"geometry":[{"lat":0.0,"lon":0.0},{"lat":0.0,"lon":0.01}],"tags":{"highway":"footway","footway":"crossing","crossing:island":"yes"}}
        ]});
        let detail = parse_way_details(&data.to_string()).unwrap();
        assert_eq!(detail.infrastructure.len(), 2);
        assert!(detail.infrastructure.iter().all(|i| i.kind == InfrastructureKind::CrossingIsland));
        assert_eq!(detail.infrastructure[0].line, [[1., 2.]]);
    }
}
