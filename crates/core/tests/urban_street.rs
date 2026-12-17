use std::sync::Arc;

use velopopuli_core::gpx::{build_route, RawPoint};
use velopopuli_core::world::{parse_ways, Road, RoadKind, Scenery, Surface, World, PLAIN_ASPHALT};

fn fixture(markings: Option<&str>, oneway: Option<&str>) -> (Arc<velopopuli_core::gpx::Route>, Scenery) {
    let point = |east: f64, north: f64| [45.0 + north / 111_195.0, 7.0 + east / 78_627.0];
    let points = [point(0., 0.), point(0., 400.)];
    let raw = points.map(|[lat, lon]| RawPoint { lat, lon, ele: Some(100.0) });
    let route = Arc::new(build_route("urban road", &raw).unwrap());
    let mut tags = serde_json::json!({"highway":"residential","lanes":"2","surface":"asphalt","sidewalk:left":"yes","sidewalk:left:width":"2","sidewalk:right":"separate"});
    if let Some(value) = markings {
        tags["lane_markings"] = value.into();
    }
    if let Some(value) = oneway {
        tags["oneway"] = value.into();
    }
    let ways = parse_ways(&serde_json::json!({"elements":[{"tags":tags,"geometry":points.map(|[lat,lon]| serde_json::json!({"lat":lat,"lon":lon}))}]}).to_string()).unwrap();
    let side_road = Road { kind: RoadKind::Minor, oneway: false, bicycle: None, line: vec![point(-40., 200.), point(0., 200.)] };
    (route, Scenery { roads: vec![side_road], ways, ..Default::default() })
}

#[test]
fn explicit_paint_and_traffic_side_do_not_change_the_carriageway() {
    let sample = 25;
    let (route, scenery) = fixture(Some("yes"), None);
    let world = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
    assert_eq!(world.half_width(sample) * 2.0, 7.0);
    assert_eq!(world.rider_offset(sample), 1.75);
    assert_eq!(world.road().looks[sample], Surface::Asphalt as u8);
    assert_eq!(world.with_left_traffic(true).rider_offset(sample), -1.75);

    let (_, unmarked) = fixture(Some("no"), None);
    let (_, unknown) = fixture(None, None);
    for details in [&unmarked, &unknown] {
        let open = World::with_map_course(route.clone(), None, 0.0, Some(details), &[], true);
        assert_eq!(open.road().looks[sample], PLAIN_ASPHALT);
        assert_eq!(open.rider_offset(sample), 1.75);
    }

    let (_, one_way) = fixture(None, Some("yes"));
    let open = World::with_map_course(route.clone(), None, 0.0, Some(&one_way), &[], true);
    assert_eq!(open.rider_offset(sample), 0.0);
    let race = World::with_map(route, None, 0.0, Some(&scenery), &[]);
    assert_eq!(race.rider_offset(sample), 0.0);
    assert!(race.structures().lit.positions.is_empty());
}

#[test]
fn attached_sidewalk_follows_the_mapped_side_and_leaves_the_junction_clear() {
    let (route, scenery) = fixture(None, None);
    let [lat, lon] = scenery.roads[0].line[1];
    let (_, junction_z) = route.to_local(lat, lon);
    let world = World::with_map_course(route, None, 0.0, Some(&scenery), &[], true);
    let mesh = world.structures().lit;
    let top = |p: &[f32]| (p[1] - 100.205).abs() < 0.02;
    assert!(mesh.positions.chunks_exact(3).any(|p| p[0] < -4.9 && top(p)));
    assert!(!mesh.positions.chunks_exact(3).any(|p| p[0] > 3.5 && top(p)));
    let at_mouth: Vec<_> = mesh.positions.chunks_exact(3).filter(|p| p[0] < -4.9 && (p[2] as f64 - junction_z).abs() < 3.0 && top(p)).collect();
    assert!(at_mouth.is_empty(), "intersection at {junction_z}: {at_mouth:?}");

    let points = scenery.ways[0].line.iter().rev().map(|&[lat, lon]| RawPoint { lat, lon, ele: Some(100.0) }).collect::<Vec<_>>();
    let reverse = World::with_map_course(Arc::new(build_route("reverse", &points).unwrap()), None, 0.0, Some(&scenery), &[], true);
    assert_eq!(reverse.rider_offset(25), 1.75);
    assert!(reverse.structures().lit.positions.chunks_exact(3).any(|p| p[0] < -4.9 && top(p)));
}

#[test]
fn road_to_cycleway_does_not_blend_the_widths_across_the_junction() {
    let point = |north: f64| [45.0 + north / 111_195.0, 7.0];
    let route = Arc::new(build_route("road into cycleway", &[point(0.), point(400.)].map(|[lat, lon]| RawPoint { lat, lon, ele: Some(100.) })).unwrap());
    let way = |kind, width, from, to| {
        serde_json::json!({"tags":{"highway":kind,"surface":"asphalt","width":width},
         "geometry":([point(from),point(to)].map(|[lat,lon]|serde_json::json!({"lat":lat,"lon":lon})))})
    };
    let tags = serde_json::json!({"elements":[way("primary","7",0.,100.),way("primary","10.25",100.,200.),way("cycleway","2.5",200.,400.)]});
    let scenery = Scenery { ways: parse_ways(&tags.to_string()).unwrap(), ..Default::default() };
    let street = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
    let race = World::with_map(route, None, 0.0, Some(&scenery), &[]);
    let width = |w: &World, d: usize| w.half_width(d / 5) * 2.0;
    assert!((width(&street, 190) - 10.25).abs() < 0.01);
    assert!((width(&street, 210) - 2.5).abs() < 0.01);
    assert!((7.0..10.25).contains(&width(&street, 100)));
    assert!(width(&race, 190) < width(&street, 190));
}

#[test]
fn short_explicit_unmarked_stretch_survives_class_smoothing() {
    let point = |north: f64| [45.0 + north / 111_195.0, 7.0];
    let route = Arc::new(build_route("short unmarked stretch", &[point(0.), point(400.)].map(|[lat, lon]| RawPoint { lat, lon, ele: Some(100.) })).unwrap());
    let way = |from, to, markings| {
        let geometry = [point(from), point(to)].map(|[lat, lon]| serde_json::json!({"lat":lat,"lon":lon}));
        serde_json::json!({"tags":{"highway":"primary","surface":"asphalt","lane_markings":markings},"geometry":geometry})
    };
    let tags = serde_json::json!({"elements":[way(0.,190.,""),way(190.,210.,"no"),way(210.,400.,"")]});
    let scenery = Scenery { ways: parse_ways(&tags.to_string()).unwrap(), ..Default::default() };
    let street = World::with_map_course(route, None, 0.0, Some(&scenery), &[], true);
    let looks = street.road().looks;
    assert_eq!(looks[35], Surface::Asphalt as u8);
    assert_eq!(looks[40], PLAIN_ASPHALT);
    assert_eq!(looks[46], Surface::Asphalt as u8);
}
