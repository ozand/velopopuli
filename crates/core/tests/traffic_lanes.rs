use std::sync::Arc;

use velopopuli_core::gpx::{build_route, RawPoint};
use velopopuli_core::world::{parse_ways, Scenery, World};

fn sample(tags: serde_json::Value, reverse: bool, track_east: f64) -> (Arc<velopopuli_core::gpx::Route>, Scenery) {
    let north = 45.0 + 300.0 / 111_195.0;
    let lon = 7.0 + track_east / 78_627.0;
    let mut points = [RawPoint { lat: 45.0, lon, ele: Some(100.0) }, RawPoint { lat: north, lon, ele: Some(100.0) }];
    if reverse {
        points.reverse();
    }
    let route = Arc::new(build_route("wide street", &points).unwrap());
    let reply = serde_json::json!({"elements": [{"tags": tags, "geometry": [{"lat": 45.0, "lon": 7.0}, {"lat": north, "lon": 7.0}]}]});
    let scenery = Scenery { ways: parse_ways(&reply.to_string()).unwrap(), ..Scenery::default() };
    (route, scenery)
}

#[test]
fn four_lane_street_moves_to_outer_lane_on_selected_side_in_both_directions() {
    // No divider paint must not be interpreted as a single lane.
    let tags = serde_json::json!({"highway":"unclassified","lanes":"4","surface":"asphalt","lane_markings":"no"});
    for reverse in [false, true] {
        let (route, scenery) = sample(tags.clone(), reverse, 0.0);
        let world = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
        let at = world.route.n / 2;
        let width = world.half_width(at) * 2.0;
        assert!(width > 10.0);
        let lane = world.rider_offset(at);
        assert!((lane - width * 0.375).abs() < 1e-8);
        assert!(lane > width * 0.25 && lane < width * 0.5);
        assert!((world.with_left_traffic(true).rider_offset(at) + lane).abs() < 1e-8);
        assert_eq!(World::with_map(route, None, 0.0, Some(&scenery), &[]).rider_offset(at), 0.0);
    }
}

#[test]
fn explicitly_one_way_or_already_offset_tracks_stay_centered_on_their_line() {
    let ordinary = serde_json::json!({"highway":"unclassified","lanes":"4","surface":"asphalt"});
    let one_way = serde_json::json!({"highway":"unclassified","lanes":"4","surface":"asphalt","oneway":"yes"});
    for (tags, track_east) in [(one_way, 0.0), (ordinary, 3.0)] {
        let (route, scenery) = sample(tags, false, track_east);
        let world = World::with_map_course(route, None, 0.0, Some(&scenery), &[], true);
        assert_eq!(world.rider_offset(world.route.n / 2), 0.0);
    }
}
