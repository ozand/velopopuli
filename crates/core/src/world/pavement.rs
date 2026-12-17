//! Shared heights and coverage for the mapped Road Ride pavement.

use std::collections::HashMap;

use super::height::smoothstep;
use super::scenery::{nearest_on_segment, to_segment, RoadStrip};
use super::{RoadKind, World, CHUNK, OPEN, ROAD_LIFT};

type Point = (f64, f64);

const JUNCTION_CELL: f64 = 24.0;
const PAVEMENT_LIFT: f64 = 0.05;

#[derive(Default)]
pub(super) struct Junctions(HashMap<(i32, i32), Vec<Junction>>);

struct Junction {
    at: Point,
    level: f64,
    reach: f64,
    lines: Vec<usize>,
}

pub(super) fn profile_kind(kind: RoadKind) -> bool {
    matches!(kind, RoadKind::Footway | RoadKind::Cycleway | RoadKind::Service | RoadKind::Pedestrian | RoadKind::Minor | RoadKind::Main | RoadKind::Major)
}

pub(super) fn profiled(strip: &RoadStrip) -> bool {
    strip.profile_segment.is_some() && !strip.steel && profile_kind(strip.kind)
}

pub(super) fn contains(quad: &[Point; 4], at: Point) -> bool {
    let mut positive = false;
    let mut negative = false;
    for i in 0..4 {
        let (a, b) = (quad[i], quad[(i + 1) % 4]);
        let turn = (b.0 - a.0) * (at.1 - a.1) - (b.1 - a.1) * (at.0 - a.0);
        positive |= turn > 1e-5;
        negative |= turn < -1e-5;
    }
    positive != negative
}

fn cross(a: Point, b: Point, p: Point) -> f64 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

fn coverage(quad: [Point; 4], a: Point, b: Point) -> Option<(f64, f64)> {
    let orientation = (cross(quad[0], quad[1], quad[2]) + cross(quad[0], quad[2], quad[3])).signum();
    if orientation == 0.0 {
        return None;
    }
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    for i in 0..4 {
        let (u, v) = (quad[i], quad[(i + 1) % 4]);
        let from = orientation * cross(u, v, a);
        let to = orientation * cross(u, v, b);
        if from < 0.0 && to < 0.0 {
            return None;
        }
        if from < 0.0 {
            lo = lo.max(from / (from - to));
        }
        if to < 0.0 {
            hi = hi.min(from / (from - to));
        }
    }
    (lo <= hi).then_some((lo, hi))
}

fn continuously_covered(quads: impl Iterator<Item = [Point; 4]>, a: Point, b: Point) -> bool {
    let mut intervals: Vec<_> = quads.filter_map(|quad| coverage(quad, a, b)).collect();
    intervals.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let mut end = 0.0_f64;
    for (lo, hi) in intervals {
        if lo > end + 0.001 {
            return false;
        }
        end = end.max(hi);
        if end >= 0.999 {
            return true;
        }
    }
    false
}

/// The mitered cross-sections, rather than a perpendicular projection, are the
/// common edges of adjacent strips and must get exactly the same endpoint height.
fn strip_progress(c: [Point; 4], a: Point, b: Point, p: Point) -> f64 {
    let inward = |u: Point, v: Point, inside: Point| cross(u, v, p) * cross(u, v, inside).signum() / (u.0 - v.0).hypot(u.1 - v.1).max(1e-6);
    let start = inward(c[0], c[1], b);
    let end = inward(c[2], c[3], a);
    if start + end > 1e-6 {
        return (start / (start + end)).clamp(0.0, 1.0);
    }
    let q = nearest_on_segment(p, a, b);
    ((q.0 - a.0).hypot(q.1 - a.1) / (b.0 - a.0).hypot(b.1 - a.1).max(1e-6)).clamp(0.0, 1.0)
}

fn cell(at: Point, size: f64) -> (i32, i32) {
    ((at.0 / size).floor() as i32, (at.1 / size).floor() as i32)
}

fn heading(strip: &RoadStrip) -> Point {
    let delta = (strip.b.0 - strip.a.0, strip.b.1 - strip.a.1);
    let len = delta.0.hypot(delta.1).max(1e-6);
    (delta.0 / len, delta.1 / len)
}

impl World {
    fn strips_at(&self, at: Point) -> impl Iterator<Item = &RoadStrip> + Clone {
        let (cx, cz) = cell(at, CHUNK);
        self.scene.roads_in(cx, cz).filter(|s| profiled(s) && !s.casing)
    }

    fn unjoined_pavement_level(&self, strip: &RoadStrip, at: Point) -> Option<f64> {
        if !profiled(strip) {
            return None;
        }
        let (line, i) = strip.profile_segment?;
        let levels = &self.road_profiles[line];
        let t = strip_progress(strip.corners, strip.a, strip.b, at);
        Some(levels[i] + (levels[i + 1] - levels[i]) * t + PAVEMENT_LIFT)
    }

    pub(super) fn road_top(&self, strip: &RoadStrip, at: Point) -> Option<f64> {
        // Tramway rails embedded at the bridge mouth must keep their gauge
        // and grade through the bank, even when terrain data drops into water.
        if strip.kind == RoadKind::Tram && !self.scene.platforms.is_empty() {
            let (top, weight) = self.bridge_approach(at)?;
            let (line, i) = strip.profile_segment?;
            let profile = &self.road_profiles[line];
            let t = strip_progress(strip.corners, strip.a, strip.b, at);
            let level = profile[i] + (profile[i + 1] - profile[i]) * t + PAVEMENT_LIFT;
            return Some(level + (top - level) * weight + if strip.steel { 0.035 } else { 0.0 });
        }
        // Junction fill caps use the level of the adjoining paved pieces.
        let surface = if strip.cap {
            self.strips_at(at).filter(|s| s.kind == strip.kind && to_segment(at, s.a, s.b) <= s.half).min_by(|a, b| to_segment(at, a.a, a.b).total_cmp(&to_segment(at, b.a, b.b)))
        } else {
            Some(strip)
        }?;
        let level = self.unjoined_pavement_level(surface, at)?;
        let (line, _) = surface.profile_segment?;
        let (cx, cz) = cell(at, JUNCTION_CELL);
        let mut correction = (0.0, None);
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                for j in self.junctions.0.get(&(x, z)).into_iter().flatten() {
                    if !j.lines.contains(&line) {
                        continue;
                    }
                    let distance = (at.0 - j.at.0).hypot(at.1 - j.at.1);
                    let weight = 1.0 - smoothstep(j.reach, j.reach + 5.0, distance);
                    if weight > correction.0 {
                        correction = (weight, Some(j.level));
                    }
                }
            }
        }
        let level = correction.1.map_or(level, |junction| level + (junction - level) * correction.0);
        Some(self.bridge_approach(at).map_or(level, |(top, weight)| level + (top - level) * weight))
    }

    pub(super) fn covered_road_edge(&self, strip: &RoadStrip, at: Point) -> bool {
        self.scene.at_tram_merge(at) || self.strips_at(at).any(|other| other.profile_segment.map(|p| p.0) != strip.profile_segment.map(|p| p.0) && contains(&other.corners, at))
    }

    /// Level all incident road polygons round a genuine surface connection.
    /// Grade-separated ways aren't in the profiled strip index.
    pub(super) fn find_junctions(&self, points: impl IntoIterator<Item = Point>) -> Junctions {
        let mut result = Junctions::default();
        for at in points {
            let candidates: Vec<_> = self.strips_at(at).filter(|s| to_segment(at, s.a, s.b) < 1.2).collect();
            let Some(main) = candidates.iter().max_by(|a, b| (a.kind as u8).cmp(&(b.kind as u8)).then_with(|| a.half.total_cmp(&b.half))) else { continue };
            let (mx, mz) = heading(main);
            let junction = candidates.iter().any(|side| {
                let (sx, sz) = heading(side);
                side.profile_segment.map(|p| p.0) != main.profile_segment.map(|p| p.0) && (mx * sx + mz * sz).abs() < 0.98
            });
            if !junction {
                continue;
            }
            let Some(level) = self.unjoined_pavement_level(main, at) else { continue };
            let entries = result.0.entry(cell(at, JUNCTION_CELL)).or_default();
            if entries.iter().any(|j| (at.0 - j.at.0).hypot(at.1 - j.at.1) < 1.0) {
                continue;
            }
            let mut lines: Vec<_> = candidates.iter().filter_map(|s| s.profile_segment.map(|p| p.0)).collect();
            lines.sort_unstable();
            lines.dedup();
            let reach = (main.half + 2.0).clamp(4.0, 13.0);
            entries.push(Junction { at, level, reach, lines });
        }
        result
    }

    fn pavement_strip_at(&self, at: Point) -> Option<&RoadStrip> {
        self.strips_at(at).filter(|s| contains(&s.corners, at)).max_by(|a, b| (a.kind as u8).cmp(&(b.kind as u8)).then_with(|| a.half.total_cmp(&b.half)))
    }

    pub(super) fn profiled_pavement_at(&self, at: Point) -> Option<f64> {
        self.pavement_strip_at(at).and_then(|s| self.road_top(s, at))
    }

    pub(super) fn pavement_half(&self, i: usize) -> f64 {
        let at = (self.route.x[i], self.route.z[i]);
        if !self.ride_pavement.get(i).is_some_and(Option::is_some) {
            return self.half_width(i);
        }
        self.pavement_strip_at(at).map_or_else(
            || self.half_width(i),
            |strip| {
                let edge = if strip.kind.marked() && strip.lanes != Some(1) { 0.18 } else { 0.0 };
                strip.half + edge
            },
        )
    }

    pub(super) fn ride_pavement(&self) -> Vec<Option<f64>> {
        if !self.road_ride {
            return Vec::new();
        }
        let kinds = self.field.kinds();
        (0..self.route.n)
            .map(|i| {
                if kinds[i] != OPEN || self.scene.fords.iter().any(|&f| f.abs_diff(i) <= 1) {
                    return None;
                }
                self.profiled_pavement_at((self.route.x[i], self.route.z[i]))
            })
            .collect()
    }

    fn map_covers_interval(&self, i: usize, j: usize) -> bool {
        if !self.ride_pavement.get(i).is_some_and(Option::is_some) || !self.ride_pavement.get(j).is_some_and(Option::is_some) {
            return false;
        }
        let a = (self.route.x[i], self.route.z[i]);
        let b = (self.route.x[j], self.route.z[j]);
        let middle = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
        continuously_covered(self.strips_at(middle).map(|s| s.corners), a, b)
    }

    pub(super) fn mapped_intervals(&self) -> Vec<bool> {
        if self.ride_pavement.is_empty() {
            return Vec::new();
        }
        let n = self.route.n;
        let mut covered: Vec<_> = (0..n).map(|i| (i + 1 < n || self.route.closed) && self.map_covers_interval(i, (i + 1) % n)).collect();
        // A rider changing between a sidewalk and a parallel carriageway may
        // traverse a short verge. The GPS trace is no evidence for a new road.
        let mut start = 0;
        for end in 0..n {
            if !covered[end] {
                continue;
            }
            if start > 0 && start < end && (end - start) as f64 * self.route.step <= 20.0 {
                let point = |i: usize| (self.route.x[i], self.route.z[i]);
                let sides = [start - 1, end].map(|i| self.pavement_strip_at(point(i)).map(|s| s.kind.is_path()));
                if matches!(sides, [Some(true), Some(false)] | [Some(false), Some(true)])
                    && (start..=end).all(|i| {
                        let p = point(i);
                        self.field.kinds()[i] == OPEN && !self.scene.fords.iter().any(|&f| f.abs_diff(i) <= 1) && self.strips_at(p).any(|s| to_segment(p, s.a, s.b) <= s.half + 2.0)
                    })
                {
                    covered[start..end].fill(true);
                }
            }
            start = end + 1;
        }
        covered
    }

    pub(super) fn road_follows_map(&self, i: usize) -> bool {
        self.mapped_intervals.get(i).copied().unwrap_or(false)
    }

    /// Changes only the displayed position. GPS, profile and ride distance use the route.
    pub fn rider_lift(&self, i: usize) -> f64 {
        self.ride_pavement.get(i).copied().flatten().map_or(0.0, |pavement| pavement - self.route.ele[i] as f64 - ROAD_LIFT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::{Crossing, Road, Scenery, ROAD_ON_MAP};
    use std::sync::Arc;

    fn point(x: f64, z: f64) -> [f64; 2] {
        [45.0 - z / 111_195.0, 7.0 + x / 78_627.0]
    }

    fn route(points: &[Point]) -> Arc<crate::gpx::Route> {
        let raw: Vec<_> = points
            .iter()
            .map(|&(x, z)| {
                let [lat, lon] = point(x, z);
                RawPoint { lat, lon, ele: Some(100.0) }
            })
            .collect();
        Arc::new(build_route("pavement junction", &raw).unwrap())
    }

    fn way(kind: RoadKind, points: &[Point]) -> Road {
        Road { kind, oneway: false, bicycle: None, line: points.iter().map(|&(x, z)| point(x, z)).collect() }
    }

    #[test]
    fn mitered_shared_edge_uses_the_same_endpoint_grade() {
        let incoming = [(0.0, -3.0), (0.0, 3.0), (7.0, 3.0), (13.0, -3.0)];
        let outgoing = [(13.0, -3.0), (7.0, 3.0), (7.0, 20.0), (13.0, 20.0)];
        let edge = (8.0, 2.0);
        assert_eq!(strip_progress(incoming, (0.0, 0.0), (10.0, 0.0), edge), 1.0);
        assert_eq!(strip_progress(outgoing, (10.0, 0.0), (10.0, 20.0), edge), 0.0);
    }

    #[test]
    fn fallback_is_retained_across_a_gap_away_from_the_midpoint() {
        let piece = |a, b| [(a, -2.0), (a, 2.0), (b, 2.0), (b, -2.0)];
        assert!(!continuously_covered([piece(0.0, 0.5), piece(1.0, 5.0)].into_iter(), (0.0, 0.0), (5.0, 0.0)));
        assert!(continuously_covered([piece(0.0, 0.5), piece(0.5, 5.0)].into_iter(), (0.0, 0.0), (5.0, 0.0)));
    }

    #[test]
    fn through_pavement_survives_when_the_route_turns() {
        let route = route(&[(-120.0, 0.0), (0.0, 0.0), (0.0, 160.0)]);
        // The major way passes through the minor way's endpoint without ending there.
        let main = way(RoadKind::Main, &[(-180.0, 0.0), (180.0, 0.0)]);
        let branch = way(RoadKind::Minor, &[(0.0, 0.0), (0.0, 180.0)]);
        let [lat, lon] = point(0.0, 0.0);
        let at = route.to_local(lat, lon);
        let unrelated = way(RoadKind::Main, &[(-180.0, 10.0), (180.0, 10.0)]);
        let scenery = Scenery { roads: vec![main, branch, unrelated], ..Default::default() };
        let mut world = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
        let main = world.strips_at(at).find(|s| s.kind == RoadKind::Main).unwrap().profile_segment.unwrap().0;
        let branch = world.strips_at(at).find(|s| s.kind == RoadKind::Minor).unwrap().profile_segment.unwrap().0;
        world.road_profiles[main].fill(100.0);
        world.road_profiles[branch].fill(105.0);
        let parallel_at = (at.0 + 5.0, at.1 + 10.0);
        let parallel = world.strips_at(parallel_at).find(|s| to_segment(parallel_at, s.a, s.b) < 1.0).unwrap().profile_segment.unwrap().0;
        world.road_profiles[parallel].fill(108.0);
        world.junctions = world.find_junctions([at]);
        world.ride_pavement = world.ride_pavement();
        world.mapped_intervals = world.mapped_intervals();

        let levels: Vec<_> = world.strips_at(at).filter(|s| to_segment(at, s.a, s.b) < 1.0).map(|s| world.road_top(s, at).unwrap()).collect();
        assert!(levels.len() >= 2 && levels.iter().all(|y| (y - 100.05).abs() < 0.01));
        let independent = world.strips_at(parallel_at).find(|s| to_segment(parallel_at, s.a, s.b) < 1.0).unwrap();
        assert!((world.road_top(independent, parallel_at).unwrap() - 108.05).abs() < 0.01);
        let looks = world.road().looks;
        assert_eq!(looks[8], ROAD_ON_MAP);
        assert_eq!(looks[looks.len() - 3], ROAD_ON_MAP);
        let continuation = (at.0 + 100.0, at.1);
        assert!(world.strips_at(continuation).any(|s| s.kind == RoadKind::Main && contains(&s.corners, continuation)));
    }

    #[test]
    fn chains_retain_the_shared_node_of_a_bending_four_way_junction() {
        let at = (0.0, 0.0);
        let route = route(&[(-120.0, 0.0), (120.0, 0.0)]);
        let roads = [(-180.0, 0.0), (180.0, 150.0), (0.0, -180.0), (0.0, 180.0)].into_iter().map(|end| way(RoadKind::Main, &[at, end])).collect();
        let scenery = Scenery { roads, ..Default::default() };
        let [lat, lon] = point(at.0, at.1);
        let at = route.to_local(lat, lon);
        let world = World::with_map_course(route, None, 0.0, Some(&scenery), &[], true);

        assert_eq!(world.road_profiles.len(), 2);
        let junction = world.junctions.0.get(&cell(at, JUNCTION_CELL)).unwrap().iter().find(|j| (at.0 - j.at.0).hypot(at.1 - j.at.1) < 0.01).unwrap();
        assert_eq!(junction.lines.len(), 2);
    }

    #[test]
    fn missing_dem_does_not_invent_hills_beside_a_level_road_ride() {
        let route = route(&[(-150.0, 0.0), (150.0, 0.0)]);
        let world = World::with_map_course(route, None, 0.0, None, &[], true);
        for (x, z) in [(0.0, 20.0), (20.0, 35.0), (40.0, 55.0), (-70.0, -55.0)] {
            assert!((world.field.roadbed_ground(x, z) - 100.0).abs() < 0.01);
        }
    }

    #[test]
    fn no_dem_uses_one_visual_grade_across_a_gap_in_the_map() {
        let mut route = route(&[(-120.0, 0.0), (120.0, 0.0)]);
        // A short recorded height error should not form a step at the edge of map coverage.
        Arc::make_mut(&mut route).ele[20..28].fill(104.0);
        let scenery = Scenery { roads: vec![way(RoadKind::Main, &[(-120.0, 0.0), (-22.0, 0.0)]), way(RoadKind::Main, &[(22.0, 0.0), (120.0, 0.0)])], ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
        let looks = world.road().looks;
        assert_eq!(looks[12], ROAD_ON_MAP);
        assert_ne!(looks[22], ROAD_ON_MAP);
        assert_eq!(route.ele[22], 104.0);
        let (x, z) = (route.x[22], route.z[22] + 9.0);
        let foundation = world.field.surface(x, z).0;
        assert!((foundation - (world.field.roadbed_ground(x, z) - super::super::height::SHOULDER_DROP)).abs() < 0.01);
        let visual = |i| route.ele[i] as f64 + world.rider_lift(i);
        for i in 15..32 {
            assert!((visual(i + 1) - visual(i)).abs() < 0.15);
        }
    }

    #[test]
    fn fallback_ribbon_stays_above_higher_terrain_samples() {
        let route = route(&[(-120.0, 0.0), (120.0, 0.0)]);
        let mut world = World::with_map_course(route, None, 0.0, Some(&Scenery::default()), &[], true);
        world.ride_pavement[20..=28].fill(Some(98.0));
        let ground = world.chunk(0, 0);
        // This vertex feeds terrain under the fallback ribbon even though the
        // raw terrain and GPS profile are both 100 m.
        assert!((ground.positions[3 * (super::super::CELLS + 1) + 1] - 97.94).abs() < 0.02);
    }

    #[test]
    fn bridge_and_unmapped_intervals_keep_the_ridden_ribbon() {
        let route = route(&[(-150.0, 0.0), (150.0, 0.0)]);
        let bridge = Crossing { tunnel: false, kind: RoadKind::Main, line: vec![point(-55.0, 0.0), point(55.0, 0.0)] };
        let road = way(RoadKind::Main, &[(-150.0, 0.0), (150.0, 0.0)]);
        let scenery = Scenery { roads: vec![road], crossings: vec![bridge], ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
        assert_ne!(world.road().looks[30], ROAD_ON_MAP);
        assert_eq!(world.rider_lift(30), 0.0);

        let fallback = World::with_map_course(route, None, 0.0, None, &[], true);
        assert!(fallback.road().looks.iter().all(|&look| look != ROAD_ON_MAP));
    }
}
