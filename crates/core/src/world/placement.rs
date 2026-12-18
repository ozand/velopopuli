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

/// Ease the displayed line in world coordinates before reapplying the lane
/// change limit. A shift in the road axis can amplify a small offset change.
fn smooth_entrances(world: &World, normals: &[Point], offsets: &mut [f64]) {
    let r = &world.route;
    let mut next = offsets.to_vec();
    for _ in 0..4 {
        for i in 1..r.n - 1 {
            next[i] = offsets[i];
            if offsets[i - 1] == 0. && offsets[i] == 0. && offsets[i + 1] == 0. {
                continue;
            }
            let (nx, nz) = normals[i];
            let across = |j: usize| {
                let (u, v) = normals[j];
                (r.x[j] - r.x[i] + u * offsets[j]) * nx + (r.z[j] - r.z[i] + v * offsets[j]) * nz
            };
            let correction = (across(i - 1) + across(i + 1) - 2. * offsets[i]) * 0.3;
            if correction.abs() < 0.03 {
                continue;
            }
            let candidate = offsets[i] + correction;
            // Do not pull a rider through the centre line at a merge. Explicit
            // contraflow keeps its own sign rather than assuming a driving side.
            if offsets[i - 1..=i + 1].iter().all(|d| *d * candidate <= 0.) || candidate * offsets[i] < 0. {
                continue;
            }
            next[i] = if candidate.abs() <= offsets[i].abs() {
                candidate
            } else {
                let limit = available(world, i, normals[i], candidate);
                candidate.clamp(-limit, limit)
            };
        }
        offsets.copy_from_slice(&next);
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
    smooth_entrances(world, &normals, &mut out);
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
    /// The local heading check needs continuous paved support at the
    /// bend, including an entry or exit with one unmatched interval.
    pub(crate) fn mapped_bend(&self, i: usize) -> bool {
        let r = &self.route;
        let start = i.saturating_sub(1);
        let end = (i + 2).min(r.n - 1);
        // A broad chord may include an earlier bend, so check the local
        // change of heading and that a real paved interval supports it.
        (start..end).any(|k| {
            if !self.road_follows_map(k) {
                return false;
            }
            let (a, b) = (normal(r, k), normal(r, k + 1));
            let dot = a.0 * b.0 + a.1 * b.1;
            if !(0.8..0.999).contains(&dot) {
                return false;
            }
            let p = self.rider_position(k);
            let q = self.rider_position(k + 1);
            self.strips_at(p).any(|s| {
                super::pavement::contains(&s.corners, p) && self.strips_at(q).any(|t| t.profile_segment.map(|id| id.0) == s.profile_segment.map(|id| id.0) && super::pavement::contains(&t.corners, q))
            })
        })
    }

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
    fn approach_from_an_unmapped_verge_stays_on_the_recorded_side() {
        let line = vec![point(0., 0.), point(200., 0.)];
        let geometry: Vec<_> = line.iter().map(|p| serde_json::json!({"lat":p[0],"lon":p[1]})).collect();
        let tags = serde_json::json!({"elements":[{"tags":{"highway":"secondary","lanes":"5","lanes:forward":"3"},"geometry":geometry}]});
        let road = Road { kind: RoadKind::Main, oneway: false, bicycle: None, line };
        let scene = Scenery { roads: vec![road], ways: parse_ways(&tags.to_string()).unwrap(), ..Default::default() };
        for reverse in [false, true] {
            for left in [false, true] {
                let sign = if reverse == left { 1. } else { -1. };
                let mut line = [(-90., 16. * sign), (-12., 7. * sign), (35., 5. * sign), (180., 5. * sign)];
                if reverse {
                    line.reverse();
                }
                let source = route(&line, 5.);
                let (r, _) = crate::world::match_road(&source, &scene).unwrap();
                let world = World::with_map_course(Arc::new(r), None, 0., Some(&scene), &[], true).with_left_traffic(left);
                let mut last = None::<f64>;
                for i in 0..world.route.n {
                    let (x, z) = world.rider_position(i);
                    let (lat, lon) = world.route.to_lat_lon(x, z);
                    let lateral = -lat * crate::gpx::M_PER_DEG * sign;
                    if (-25. ..=50.).contains(&(lon * crate::gpx::M_PER_DEG)) {
                        assert!(lateral > 0., "crossed the road axis at {i}: {lateral}");
                        if let Some(previous) = last {
                            assert!((lateral - previous).abs() < 2., "jump at {i}: {previous} to {lateral}");
                        }
                        last = Some(lateral);
                    }
                }
                assert!(last.is_some());
            }
        }
    }

    #[test]
    fn local_heading_exception_requires_a_bend_on_one_paved_profile() {
        let line = [(-100., 0.), (-20., 0.), (0., 8.), (20., 24.), (90., 80.)];
        let r = Arc::new(route(&line, 5.));
        let surface = Road { kind: RoadKind::Service, oneway: false, bicycle: None, line: r.lat.iter().zip(&r.lon).map(|(&lat, &lon)| [lat, lon]).collect() };
        let world = World::with_map_course(r.clone(), None, 0., Some(&Scenery { roads: vec![surface], ..Default::default() }), &[], true);
        let empty = World::with_map_course(r.clone(), None, 0., Some(&Scenery::default()), &[], true);
        assert!((1..r.n - 1).any(|i| world.mapped_bend(i)));
        assert!(!world.mapped_bend(4));
        assert!(!(1..r.n - 1).any(|i| empty.mapped_bend(i)));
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
