//! Resolve lateral rider placement once, after the visible pavement is known.
use super::{pavement::coverage, World};
use crate::gpx::Route;

type Point = (f64, f64);

/// Right-hand normal to the same route tangent used by the renderer.
fn normal(r: &Route, i: usize) -> Point {
    let a = i.saturating_sub(1);
    let b = (i + 1).min(r.n - 1);
    let (dx, dz) = (r.x[b] - r.x[a], r.z[b] - r.z[a]);
    let len = dx.hypot(dz).max(1e-8);
    (-dz / len, dx / len)
}

/// At a fork the centre moves even when the recorded rider goes straight.
/// Project neighbouring lane positions onto this cross section. Ignore points
/// around a sharp turn, and don't shift a road with no lateral evidence.
fn target(r: &Route, normals: &[Point], offsets: &[f64], i: usize) -> f64 {
    const REACH: f64 = 30.;
    let n = (REACH / r.step).ceil() as usize;
    let (u, v) = normals[i];
    let (mut sum, mut weights) = (0., 0.);
    let mut changing = false;
    for j in i.saturating_sub(n)..=(i + n).min(r.n - 1) {
        let w = REACH - i.abs_diff(j) as f64 * r.step;
        if w <= 0. {
            continue;
        }
        let dot = normals[j].0 * u + normals[j].1 * v;
        if dot < 0.86 {
            continue;
        }
        changing |= (offsets[j] - offsets[i]).abs() > 0.05;
        let across = (r.x[j] - r.x[i]) * u + (r.z[j] - r.z[i]) * v;
        sum += w * (across + dot * offsets[j]);
        weights += w;
    }
    if changing && weights > 0. {
        sum / weights
    } else {
        offsets[i]
    }
}

/// Use contiguous road surfaces only. A sidewalk, median or perpendicular
/// branch cannot extend the usable strip. Keep the existing one-metre clearance.
fn available(world: &World, i: usize, normal: Point, offset: f64) -> f64 {
    if offset == 0. || world.half_width(i) <= 1.8 {
        return 0.;
    }
    // A ribbon interval owns both cross sections. On its final sample the
    // narrower outgoing way alone would prematurely pull the rider inwards.
    if !world.road_follows_map(i) || (i > 0 && !world.road_follows_map(i - 1)) {
        return (world.half_width(i) - 1.).max(0.);
    }
    let at = (world.route.x[i], world.route.z[i]);
    let span = offset.abs() + 1.;
    let end = (at.0 + normal.0 * span * offset.signum(), at.1 + normal.1 * span * offset.signum());
    let mut pieces: Vec<_> = world
        .strips_at(at)
        .filter_map(|s| {
            if s.kind.is_path() || s.kind == super::RoadKind::Pedestrian {
                return None;
            }
            let (dx, dz) = (s.b.0 - s.a.0, s.b.1 - s.a.1);
            if (dx * normal.0 + dz * normal.1).abs() > 0.7 * dx.hypot(dz) {
                return None;
            }
            coverage(s.corners, at, end)
        })
        .collect();
    pieces.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut reach = 0.0_f64;
    for (from, to) in pieces {
        if from > reach + 0.001 {
            break;
        }
        reach = reach.max(to);
    }
    (reach * span - 1.).max(0.)
}

/// Anticipate a narrowing, then leave it gradually. Both passes only reduce
/// magnitudes, so the resulting line stays within each sample's available space.
fn ease(v: &mut [f64], step: f64) {
    let change = 0.25 * step;
    let bound = |a: f64, b: f64| if a * b < 0. { 0. } else { b.signum() * b.abs().min(a.abs() + change) };
    for i in 1..v.len() {
        v[i] = bound(v[i - 1], v[i]);
    }
    for i in (1..v.len()).rev() {
        v[i - 1] = bound(v[i], v[i - 1]);
    }
}

pub(super) fn positions(world: &World) -> Vec<f64> {
    let r = &world.route;
    if world.scene.rider_offsets.is_empty() {
        return Vec::new();
    }
    let preferred: Vec<_> = (0..r.n).map(|i| world.preferred_offset(i)).collect();
    let normals: Vec<_> = (0..r.n).map(|i| normal(r, i)).collect();
    let mut out: Vec<_> = (0..r.n)
        .map(|i| {
            let wanted = target(r, &normals, &preferred, i);
            if preferred[i] * wanted < 0. {
                return 0.;
            }
            let limit = available(world, i, normals[i], wanted);
            wanted.clamp(-limit, limit)
        })
        .collect();
    ease(&mut out, r.step);
    if r.closed {
        let last = r.n - 1;
        let seam = if out[0] * out[last] <= 0. { 0. } else { out[0].signum() * out[0].abs().min(out[last].abs()) };
        out[0] = seam;
        out[last] = seam;
        ease(&mut out, r.step);
    }
    out
}

impl World {
    /// Horizontal location in local metres at the renderer's route knots.
    pub fn rider_position(&self, i: usize) -> Point {
        let r = &self.route;
        let (u, v) = normal(r, i);
        let d = self.rider_offset(i);
        (r.x[i] + u * d, r.z[i] + v * d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route_with_step, RawPoint};
    use crate::world::{parse_ways, Road, RoadKind, Scenery};
    use std::sync::Arc;

    fn point(x: f64, z: f64) -> [f64; 2] {
        [-z / crate::gpx::M_PER_DEG, x / crate::gpx::M_PER_DEG]
    }

    fn route(points: &[Point], step: f64) -> Route {
        let raw: Vec<_> = points
            .iter()
            .map(|&(x, z)| {
                let [lat, lon] = point(x, z);
                RawPoint { lat, lon, ele: Some(100.) }
            })
            .collect();
        build_route_with_step("split", &raw, step).unwrap()
    }

    #[test]
    fn five_to_two_lanes_and_a_short_untagged_gap_keep_the_displayed_line_continuous() {
        let line = |a, b| vec![point(a, 0.), point(b, 0.)];
        let road = |a, b| Road { kind: RoadKind::Main, oneway: false, bicycle: None, line: line(a, b) };
        let tagged = |a, b, n: &str| {
            let geometry: Vec<_> = line(a, b).iter().map(|p| serde_json::json!({"lat":p[0],"lon":p[1]})).collect();
            serde_json::json!({"tags":{"highway":"secondary","lanes":n,"lanes:forward":if n=="5" {"3"} else {"1"}},"geometry":geometry})
        };
        let ways = parse_ways(&serde_json::json!({"elements":[tagged(-150.,-5.,"5"),tagged(5.,150.,"2")]}).to_string()).unwrap();
        let scenery = Scenery { ways, roads: vec![road(-150., 0.), road(0., 150.)], ..Default::default() };
        for direction in [-1., 1.] {
            for left in [false, true] {
                let r = Arc::new(route(&[(-120. * direction, 0.), (120. * direction, 0.)], 5.));
                let world = World::with_map_course(r.clone(), None, 0., Some(&scenery), &[], true).with_left_traffic(left);
                let side = if left { -1. } else { 1. };
                let offset = |i| side * world.rider_offset(i);
                let mid = r.n / 2;
                let (wide, narrow) = if direction > 0. { (mid - 13, mid + 13) } else { (mid + 13, mid - 13) };
                assert!(offset(wide) > 5. && (1.3..2.2).contains(&offset(narrow)), "{} {}", offset(wide), offset(narrow));
                for i in mid - 10..=mid + 10 {
                    assert!(offset(i) > 0.5, "reset at {i}");
                    assert!((world.rider_position(i).1 - world.rider_position(i - 1).1).abs() <= 1.251);
                }
                let source = world.with_original_track(true);
                assert!((0..r.n).all(|i| source.rider_position(i) == (r.x[i], r.z[i])));
            }
        }
    }

    #[test]
    fn both_ends_of_a_short_ribbon_use_its_paved_width() {
        let r = Arc::new(route(&[(-60., 0.), (60., 0.)], 5.));
        let street = Road { kind: RoadKind::Minor, oneway: false, bicycle: None, line: vec![point(-100., 0.), point(100., 0.)] };
        let map = Scenery { roads: vec![street], ..Default::default() };
        let mut world = World::with_map_course(r.clone(), None, 0., Some(&map), &[], true);
        let i = r.n / 2;
        world.scene.widths.fill(11.);
        world.mapped_intervals[i - 1] = false;
        for side in [-1., 1.] {
            assert_eq!(available(&world, i - 1, normal(&r, i - 1), side * 5.), 4.5);
            assert_eq!(available(&world, i, normal(&r, i), side * 5.), 4.5);
            assert!((available(&world, i + 1, normal(&r, i + 1), side * 5.) - 2.).abs() < 0.01);
            world.scene.widths[i] = 2.;
            assert_eq!(available(&world, i, normal(&r, i), side * 5.), 0.);
            world.scene.widths[i] = 11.;
        }
    }

    #[test]
    fn projected_targets_follow_a_shifting_axis_and_preserve_distinct_turns() {
        for sign in [-1., 1.] {
            let r = route(&[(-100., 0.), (-15., 0.), (15., 5. * sign), (100., 5. * sign)], 5.);
            let normals: Vec<_> = (0..r.n).map(|i| normal(&r, i)).collect();
            let offsets: Vec<_> =
                r.x.iter()
                    .map(|&x| {
                        if x < -5. {
                            6.7 * sign
                        } else if x.abs() < 5. {
                            0.
                        } else {
                            1.7 * sign
                        }
                    })
                    .collect();
            let mid = r.n / 2;
            let filtered = target(&r, &normals, &offsets, mid);
            assert!(filtered * sign > 2.5);
            let visible = |i: usize| r.z[i] + normals[i].1 * target(&r, &normals, &offsets, i);
            assert!((mid - 6..mid + 6).all(|i| (visible(i) - visible(i + 1)).abs() < 1.0));
        }
        let r = route(&[(-70., 0.), (0., 0.), (0., 70.)], 5.);
        let normals: Vec<_> = (0..r.n).map(|i| normal(&r, i)).collect();
        let mut offsets = vec![0.; r.n];
        offsets[..r.n / 2].fill(3.);
        assert_eq!(target(&r, &normals, &offsets, r.n / 2 + 2), 0.);
    }
}
