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

pub(super) type Underpasses = HashMap<usize, Vec<Underpass>>;

#[derive(Clone, Copy)]
pub(super) struct Underpass {
    at: Point,
    ceiling: f64,
    reach: f64,
}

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

pub(super) fn coverage(quad: [Point; 4], a: Point, b: Point) -> Option<(f64, f64)> {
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
    fn streets_at(&self, at: Point) -> impl Iterator<Item = &RoadStrip> {
        self.strips_at(at).filter(|s| matches!(s.kind, RoadKind::Main | RoadKind::Major | RoadKind::Minor | RoadKind::Service))
    }

    // The pavement on either arm of a junction may be close to the same
    // sidewalk. Use the connected street grades, then rebuild path junctions.
    pub(super) fn align_verges(&mut self, scenery: &super::Scenery) {
        use super::InfrastructureKind::{Embankment, RetainingWall};
        let walls: Vec<_> = scenery
            .infrastructure
            .iter()
            .filter(|f| f.layer == 0 && matches!(f.kind, RetainingWall | Embankment))
            .flat_map(|f| f.line.windows(2))
            .map(|pair| {
                let local = |p: [f64; 2]| self.route.to_local(p[0], p[1]);
                (local(pair[0]), local(pair[1]))
            })
            .collect();
        let mut anchors = Vec::new();
        for path in self.scene.road_strips.iter().filter(|s| profiled(s) && s.kind.is_path() && !s.casing) {
            let (line, i) = path.profile_segment.unwrap();
            for (k, at) in [(i, path.a), (i + 1, path.b)] {
                if k == i && i > 0 {
                    continue;
                }
                let original = self.road_profiles[line][k];
                let mut low = f64::NEG_INFINITY;
                let mut high = f64::INFINITY;
                for street in self.streets_at(at) {
                    let foot = nearest_on_segment(at, street.a, street.b);
                    let edge = (at.0 - foot.0).hypot(at.1 - foot.1) - street.half;
                    if edge >= 18.0 {
                        continue;
                    }
                    // Beyond a segment end, only a real junction can supply
                    // the grade. Do not extend an approach along a parallel road.
                    let (dx, dz) = heading(street);
                    if ((at.0 - foot.0) * dx + (at.1 - foot.1) * dz).abs() > 1.0 {
                        continue;
                    }
                    let Some(y) = self.road_top(street, foot) else { continue };
                    let delta = y - PAVEMENT_LIFT - original;
                    if delta.abs() >= 3.0 || walls.iter().any(|&(a, b)| super::scenery::crossing(at, foot, a, b).is_some()) {
                        continue;
                    }
                    // A corner can be close to two streets. Keep the path
                    // within a gentle crossfall of each, easing back to its
                    // independent grade beyond the grass strip.
                    let weight = (1. - smoothstep(6., 18., edge)) * (1. - smoothstep(2.5, 3., delta.abs()));
                    let allowance = (edge - 4.).max(0.) * 0.045;
                    if delta < -allowance {
                        high = high.min((delta + allowance) * weight);
                    } else if delta > allowance {
                        low = low.max((delta - allowance) * weight);
                    }
                }
                // Do not build a mound at the foot of a rising branch.
                let adjustment = 0.0_f64.max(low).min(high);
                if adjustment != 0. {
                    anchors.push((line, k, adjustment));
                }
            }
        }
        for (line, k, adjustment) in anchors {
            self.road_profiles[line][k] += adjustment;
        }
    }

    // Ease the fallback ribbon into the actual paved endpoints. A short verge
    // has no reliable independent height. Across a longer gap keep the DEM's
    // grade and fade only the mismatch at each end over the first 25 metres.
    pub(super) fn fit_pavement_gaps(&mut self, ground: &[f64]) {
        let eligible = |i: usize| self.field.kinds()[i] == OPEN && !self.scene.fords.iter().any(|&f| f.abs_diff(i) <= 1);
        let mut i = 0;
        while i < ground.len() {
            if self.ride_pavement[i].is_some() || !eligible(i) {
                i += 1;
                continue;
            }
            let start = i;
            while i < ground.len() && self.ride_pavement[i].is_none() && eligible(i) {
                i += 1;
            }
            let end = i;
            let left = start.checked_sub(1).and_then(|k| self.ride_pavement[k]);
            let right = self.ride_pavement.get(end).copied().flatten();
            let span = (end - start + 1) as f64 * self.route.step;
            let fade = if left.is_some() && right.is_some() { span.min(25.) } else { 25. };
            for j in start..end {
                let d = (j - start + 1) as f64 * self.route.step;
                let height = match (left, right) {
                    (Some(a), Some(b)) if span <= 20. => a + (b - a) * d / span,
                    _ => {
                        let shift = |y: f64, k: usize, distance: f64| {
                            // The ribbon and mapped asphalt have different drawing lifts.
                            // Preserve that clearance on terrain that already agrees.
                            let offset = y - PAVEMENT_LIFT - ground[k];
                            offset * (1. - distance / fade).max(0.)
                        };
                        ground[j] + ROAD_LIFT + left.map_or(0., |y| shift(y, start - 1, d)) + right.map_or(0., |y| shift(y, end, span - d))
                    }
                };
                self.ride_pavement[j] = Some(height);
            }
        }
    }

    // A ten-metre terrain triangle may descend to the river between two
    // level pavements. Span only the narrow strip between their facing edges.
    pub(super) fn verge_surface(&self, cx: i32, cz: i32, mesh: &mut super::TriMesh) {
        let edge = |path: &RoadStrip, centre: Point, p: Point| {
            let y = self.road_top(path, p)?;
            let dir = (p.0 - centre.0, p.1 - centre.1);
            let (s, t) = heading(path);
            let mut best = None;
            let mut gap = 4.5;
            for road in self.streets_at(p) {
                if to_segment(p, road.a, road.b) > road.half + gap {
                    continue;
                }
                let [a, b, c, d] = road.corners;
                let foot = nearest_on_segment(p, road.a, road.b);
                if (foot.0 - centre.0) * dir.0 + (foot.1 - centre.1) * dir.1 <= 0. {
                    continue;
                }
                let (u, v) = heading(road);
                if (u * s + v * t).abs() < 0.72 {
                    continue;
                }
                let q = if contains(&road.corners, p) {
                    p
                } else if to_segment(p, a, d) < to_segment(p, b, c) {
                    nearest_on_segment(p, a, d)
                } else {
                    nearest_on_segment(p, b, c)
                };
                let dist = (p.0 - q.0).hypot(p.1 - q.1);
                if dist >= gap {
                    continue;
                }
                let top = self.road_top(road, q)?;
                if (top - y).abs() > 0.18 {
                    continue;
                }
                gap = dist;
                best = Some(([p.0, y - super::height::SHOULDER_DROP, p.1], [q.0, top - super::height::SHOULDER_DROP, q.1]));
            }
            best
        };
        for s in self.scene.roads_in(cx, cz).filter(|s| s.kind.is_path() && profiled(s) && !s.casing && cell(s.a, CHUNK) == (cx, cz)) {
            let [a, b, c, d] = s.corners;
            for (p, q) in [(a, d), (b, c)] {
                let (Some((left, far_left)), Some((right, far_right))) = (edge(s, s.a, p), edge(s, s.b, q)) else { continue };
                if left == far_left && right == far_right {
                    continue;
                }
                let middle = ((left[0] + right[0] + far_left[0] + far_right[0]) * 0.25, (left[2] + right[2] + far_left[2] + far_right[2]) * 0.25);
                if self.scene.strips.get(&cell(middle, CHUNK)).is_some_and(|water| water.iter().any(|w| to_segment(middle, w.a, w.b) < w.half)) {
                    continue;
                }
                mesh.quad([left, right, far_right, far_left], [0., 1., 0.], [[0.15, 0.23, 0.05]; 4]);
            }
        }
    }

    pub(super) fn strips_at(&self, at: Point) -> impl Iterator<Item = &RoadStrip> + Clone {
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
        if strip.kind == RoadKind::Tram {
            let (line, i) = strip.profile_segment?;
            let profile = &self.road_profiles[line];
            let t = strip_progress(strip.corners, strip.a, strip.b, at);
            let level = profile[i] + (profile[i + 1] - profile[i]) * t + PAVEMENT_LIFT;
            let top = self.bridge_approach(at).map_or(level, |(top, weight)| level + (top - level) * weight);
            // Ground streets are profiled separately. Where the steel crosses
            // asphalt, both rails must follow the actual junction height.
            let pavement = self.strips_at(at).filter(|s| contains(&s.corners, at)).max_by_key(|s| s.kind);
            let level = pavement.and_then(|s| self.road_top(s, at)).unwrap_or(top);
            return Some(self.lower_grade(line, at, level) + if strip.steel { 0.035 } else { 0.0 });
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
        // The mouths of successive exits can overlap. Blend the incident
        // grades instead of switching abruptly to the first strongest anchor.
        let (mut weighted_level, mut total, mut influence) = (0.0, 0.0, 0.0_f64);
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                for j in self.junctions.0.get(&(x, z)).into_iter().flatten() {
                    if !j.lines.contains(&line) {
                        continue;
                    }
                    let distance = (at.0 - j.at.0).hypot(at.1 - j.at.1);
                    let weight = 1.0 - smoothstep(j.reach, j.reach + 5.0, distance);
                    let contribution = weight / distance.max(0.001);
                    weighted_level += j.level * contribution;
                    total += contribution;
                    influence = influence.max(weight);
                }
            }
        }
        let level = if total > 0.0 { level + (weighted_level / total - level) * influence } else { level };
        let top = self.bridge_approach(at).map_or(level, |(top, weight)| level + (top - level) * weight);
        Some(self.lower_grade(line, at, top))
    }

    fn lower_grade(&self, line: usize, at: Point, mut top: f64) -> f64 {
        for crossing in self.underpasses.get(&line).into_iter().flatten() {
            let distance = (at.0 - crossing.at.0).hypot(at.1 - crossing.at.1);
            // Ease back to the existing grade along the lower street.
            let weight = 1.0 - smoothstep(crossing.reach, crossing.reach + 80., distance);
            top -= (top - crossing.ceiling).max(0.0) * weight;
        }
        top
    }

    /// A profiled street can otherwise cut across the top of a bridge even
    /// after the terrain underneath has been lowered. Only an actual crossing
    /// inside the span qualifies, never a parallel road or a junction at the end.
    pub(super) fn find_underpasses(&self) -> Underpasses {
        let mut crossings = Underpasses::default();
        let mut approaches = std::collections::HashSet::new();
        for (kind, from, to) in super::scenery::runs(self.field.kinds()) {
            if kind != super::BRIDGE {
                continue;
            }
            // The approaches themselves may meet a lower street nearby.
            // Never propagate its clearance back onto the bridge entrance.
            for i in [from.saturating_sub(1), (to + 1).min(self.route.n - 1)] {
                let at = (self.route.x[i], self.route.z[i]);
                if let Some((line, _)) = self.pavement_strip_at(at).and_then(|s| s.profile_segment) {
                    approaches.insert(line);
                }
            }
            for i in from..to {
                let a = (self.route.x[i], self.route.z[i]);
                let b = (self.route.x[i + 1], self.route.z[i + 1]);
                let (cx, cz) = cell(a, CHUNK);
                for strip in self.scene.roads_in(cx, cz).filter(|s| !s.casing && !s.steel && s.profile_segment.is_some() && (profile_kind(s.kind) || s.kind == RoadKind::Tram)) {
                    let Some(t) = super::scenery::crossing(a, b, strip.a, strip.b) else { continue };
                    let end_distance = ((i - from) as f64 + t).min((to - i) as f64 - t) * self.route.step;
                    let (dx, dz) = heading(strip);
                    let sine = ((b.0 - a.0) * dz - (b.1 - a.1) * dx).abs() / (b.0 - a.0).hypot(b.1 - a.1).max(1e-6);
                    if end_distance < strip.half + 4.0 || sine < 0.4 {
                        continue;
                    }
                    let at = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                    let deck = self.field.road_elevation(i) * (1.0 - t) + self.field.road_elevation(i + 1) * t + ROAD_LIFT;
                    let entries = crossings.entry(strip.profile_segment.unwrap().0).or_default();
                    if !entries.iter().any(|e| (e.at.0 - at.0).hypot(e.at.1 - at.1) < 1.0) {
                        entries.push(Underpass { at, ceiling: deck - super::DECK_DEPTH - super::scenery::HEADROOM, reach: (self.half_width(i) + 3.0) / sine });
                    }
                }
            }
        }
        // A branch of the lower road must start at the same height as its
        // parent. Follow only incident ground profiles near the crossing.
        let mut branches = Vec::new();
        for joint in self.junctions.0.values().flatten() {
            for source in &joint.lines {
                for crossing in crossings.get(source).into_iter().flatten() {
                    if (joint.at.0 - crossing.at.0).hypot(joint.at.1 - crossing.at.1) > crossing.reach + 35.0 {
                        continue;
                    }
                    for &target in &joint.lines {
                        if !crossings.contains_key(&target) && !approaches.contains(&target) {
                            branches.push((target, *crossing));
                        }
                    }
                }
            }
        }
        for (line, crossing) in branches {
            let entries = crossings.entry(line).or_default();
            if !entries.iter().any(|e| e.at == crossing.at) {
                entries.push(crossing);
            }
        }
        crossings
    }

    /// Clip a shoulder that would run into another pavement. Falling straight
    /// down to the coarse terrain here leaves a vertical wall at a path fork.
    pub(super) fn verge_limit(&self, strip: &RoadStrip, a: Point, b: Point) -> Option<[f64; 3]> {
        let (t, other) = self
            .strips_at(a)
            .filter(|s| s.profile_segment.map(|p| p.0) != strip.profile_segment.map(|p| p.0))
            .filter_map(|s| coverage(s.corners, a, b).map(|(start, _)| (start, s)))
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        let p = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let y = self.road_top(other, p)?;
        Some([p.0, y - super::height::SHOULDER_DROP, p.1])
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
        if self.field.kinds().get(i) == Some(&super::BRIDGE) {
            return self.field.road_elevation(i) - self.route.ele[i] as f64;
        }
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
    fn short_verge_joins_footway_terrain_and_rider_in_both_directions() {
        for reverse in [false, true] {
            let mut course = [(-65., 0.), (-8., 0.), (8., 6.), (65., 6.)];
            if reverse {
                course.reverse();
            }
            let r = route(&course);
            let street = way(RoadKind::Main, &[(-100., 0.), (100., 0.)]);
            let path = way(RoadKind::Footway, &[(-100., 6.), (100., 6.)]);
            let sc = Scenery { roads: vec![street, path], ..Default::default() };
            let mut world = World::with_map_course(r.clone(), None, 0., Some(&sc), &[], true);
            let [lat, lon] = point(0., 0.);
            let origin = r.to_local(lat, lon);
            let line = |kind| world.strips_at(origin).find(|s| s.kind == kind).unwrap().profile_segment.unwrap().0;
            let (road, walk) = (line(RoadKind::Main), line(RoadKind::Footway));
            for s in &world.scene.road_strips {
                if let Some((id, i)) = s.profile_segment {
                    for (k, x) in [(i, s.a.0), (i + 1, s.b.0)] {
                        world.road_profiles[id][k] = 100. + 0.03 * x + if id == walk { 1.4 } else { 0. };
                    }
                }
            }
            world.align_verges(&sc);
            world.ride_pavement = world.ride_pavement();
            assert!(world.ride_pavement.iter().any(Option::is_none));
            world.fit_pavement_gaps(&vec![105.; r.n]);
            for i in 0..r.n {
                let top = r.ele[i] as f64 + world.rider_lift(i) + ROAD_LIFT;
                assert!((top - 100. - 0.03 * r.x[i] - PAVEMENT_LIFT).abs() < 0.04, "{i}: {top}");
            }
            assert!((world.road_profiles[road][0] - world.road_profiles[road].last().unwrap()).abs() > 5.);
            let mut soil = super::super::TriMesh::default();
            let (cx, cz) = cell(origin, CHUNK);
            for x in cx - 1..=cx + 1 {
                for z in cz - 1..=cz + 1 {
                    world.verge_surface(x, z, &mut soil);
                }
            }
            assert!(!soil.positions.is_empty());
            for v in soil.positions.chunks_exact(3) {
                assert!((v[1] as f64 - 100. - 0.03 * v[0] as f64 - PAVEMENT_LIFT + super::super::height::SHOULDER_DROP).abs() < 0.03);
            }
        }
    }

    #[test]
    fn path_turning_across_a_rising_branch_has_no_single_vertex_mound() {
        let r = route(&[(-60., 0.), (60., 0.)]);
        let sc = Scenery {
            roads: vec![way(RoadKind::Main, &[(-100., 0.), (100., 0.)]), way(RoadKind::Minor, &[(0., -50.), (0., 80.)]), way(RoadKind::Footway, &[(-60., 6.), (-8., 6.), (-6., 8.), (-6., 50.)])],
            ..Default::default()
        };
        let mut world = World::with_map_course(r.clone(), None, 0., Some(&sc), &[], true);
        for s in &world.scene.road_strips {
            if let Some((id, _)) = s.profile_segment {
                world.road_profiles[id].fill(if s.kind == RoadKind::Main { 100. } else { 101.6 });
            }
        }
        world.align_verges(&sc);
        let [lat, lon] = point(-6., 8.);
        let y = world.profiled_pavement_at(r.to_local(lat, lon)).unwrap();
        assert!((y - 100.05).abs() < 0.12, "corner height {y}");
    }

    #[test]
    fn shoulder_stops_at_the_near_edge_of_a_joining_walk() {
        let r = route(&[(-60., 0.), (60., 0.)]);
        let sc = Scenery { roads: vec![way(RoadKind::Main, &[(-100., 0.), (100., 0.)]), way(RoadKind::Footway, &[(-100., 6.), (100., 6.)])], ..Default::default() };
        let world = World::with_map_course(r.clone(), None, 0., Some(&sc), &[], true);
        let [lat, lon] = point(1., 0.);
        let at = r.to_local(lat, lon);
        let road = world.streets_at(at).next().unwrap();
        let [_, y, z] = world.verge_limit(road, (at.0, at.1 + 3.75), (at.0, at.1 + 6.)).unwrap();
        assert!((z - at.1 - 5.1).abs() < 0.03);
        assert!((y - 99.99).abs() < 0.03);
    }

    #[test]
    fn retaining_wall_and_separate_grade_protect_parallel_paths() {
        let r = route(&[(-60., 0.), (60., 0.)]);
        let mut sc = Scenery { roads: vec![way(RoadKind::Main, &[(-100., 0.), (100., 0.)]), way(RoadKind::Cycleway, &[(-100., 6.), (100., 6.)])], ..Default::default() };
        let mut world = World::with_map_course(r, None, 0., Some(&sc), &[], true);
        let id = world.scene.road_strips.iter().find(|s| s.kind == RoadKind::Cycleway).unwrap().profile_segment.unwrap().0;
        world.road_profiles[id].fill(105.);
        world.align_verges(&sc);
        assert!(world.road_profiles[id].iter().all(|&y| y == 105.));
        sc.infrastructure.push(crate::world::Infrastructure { kind: crate::world::InfrastructureKind::RetainingWall, layer: 0, line: vec![point(-110., 3.), point(110., 3.)] });
        world.road_profiles[id].fill(101.);
        world.align_verges(&sc);
        assert!(world.road_profiles[id].iter().all(|&y| y == 101.));
    }

    #[test]
    fn overlapping_exit_grades_are_continuous_in_both_directions() {
        let road = way(RoadKind::Main, &[(-100., 0.), (100., 0.)]);
        let scenery = Scenery { roads: vec![road], ..Default::default() };
        let mut world = World::with_map_course(route(&[(-100., 0.), (100., 0.)]), None, 0., Some(&scenery), &[], true);
        for (x, level) in [(-5., 99.), (5., 101.)] {
            let at = (x, 0.);
            world.junctions.0.entry(cell(at, JUNCTION_CELL)).or_default().push(Junction { at, level, reach: 7., lines: vec![0] });
        }
        let y = |x| world.profiled_pavement_at((x, 0.)).unwrap();
        assert!((y(0.) - 100.).abs() < 0.01);
        assert!((y(-0.1) - y(0.1)).abs() < 0.1);
        assert!((y(-5.) - 99.).abs() < 0.01 && (y(5.) - 101.).abs() < 0.01);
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
    fn both_bridge_ends_meet_visual_pavement_even_with_bad_recorded_altitudes() {
        use crate::world::{Dem, BRIDGE, ROAD_SECTION, TILE};
        for height in [90.0, 110.0] {
            let mut route = route(&[(-160., 0.), (160., 0.)]);
            Arc::make_mut(&mut route).ele.fill(height);
            let bridge = Crossing { tunnel: false, kind: RoadKind::Main, line: vec![point(-55., 0.), point(55., 0.)] };
            let roads = vec![way(RoadKind::Main, &[(-160., 0.), (-55., 0.)]), way(RoadKind::Main, &[(55., 0.), (160., 0.)])];
            let scenery = Scenery { roads, crossings: vec![bridge], ..Default::default() };
            let (zoom, keys) = Dem::plan(&route).unwrap();
            let mut dem = Dem::new(zoom);
            let flat = [128, 100, 0].repeat(TILE * TILE);
            for key in keys {
                dem.insert_rgb(key, &flat, 3);
            }
            let world = World::with_map_course(route.clone(), Some(dem), 0., Some(&scenery), &[], true);
            let road = world.road();
            let mid = route.n / 2;
            assert_eq!(world.field.kinds()[mid], BRIDGE);
            let top = |i| route.ele[i] as f64 + ROAD_LIFT + world.rider_lift(i);
            for i in 1..route.n {
                assert!((top(i) - top(i - 1)).abs() < 0.05);
                assert!((road.positions[(i * ROAD_SECTION + 2) * 3 + 1] as f64 - top(i)).abs() < 0.001);
            }
            assert!((world.road_paint_point(mid, 0.5, 0.012)[1] - top(mid) - 0.012).abs() < 0.001);
            assert!(world.field.height(route.x[mid], route.z[mid]).0 < top(mid) - 4.0);
            assert!(route.ele.iter().all(|&y| y == height));
        }
    }

    #[test]
    fn a_partial_bridge_continues_the_recorded_slope_from_its_one_visible_bank() {
        let mut route = route(&[(-160., 0.), (160., 0.)]);
        for (i, height) in Arc::make_mut(&mut route).ele.iter_mut().enumerate() {
            *height = 110. + i as f32 * 0.1;
        }
        let bridge = Crossing { tunnel: false, kind: RoadKind::Main, line: vec![point(-200., 0.), point(-50., 0.)] };
        let scenery = Scenery { crossings: vec![bridge], ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0., Some(&scenery), &[], true);
        let bank = world.field.kinds().iter().position(|&k| k == OPEN).unwrap();
        assert!(bank > 2);
        let top = |i| route.ele[i] as f64 + world.rider_lift(i);
        for i in 1..=bank {
            assert!((top(i) - top(i - 1) - 0.1).abs() < 0.001);
        }
    }

    #[test]
    fn only_a_transverse_lower_street_needs_clearance_under_the_deck() {
        let route = route(&[(-160., 0.), (160., 0.)]);
        let bridge = Crossing { tunnel: false, kind: RoadKind::Main, line: vec![point(-55., 0.), point(55., 0.)] };
        let roads = vec![way(RoadKind::Main, &[(0., -180.), (0., 180.)]), way(RoadKind::Minor, &[(15., -20.), (15., -180.)])];
        let scenery = Scenery { roads, crossings: vec![bridge], ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0., Some(&scenery), &[], true);
        let deck = world.field.road_elevation(route.n / 2) + ROAD_LIFT;
        let level = |x, z| {
            let [lat, lon] = point(x, z);
            world.profiled_pavement_at(route.to_local(lat, lon)).unwrap()
        };
        assert!((deck - level(0., 0.)) >= super::super::DECK_DEPTH + super::super::scenery::HEADROOM - 0.01);
        assert!((level(15., -25.) - 100.05).abs() < 0.01);
        assert!((level(0., -125.) - 100.05).abs() < 0.01);
    }

    #[test]
    fn lower_tram_and_connected_ramp_stay_under_the_bridge() {
        let route = route(&[(-160., 0.), (160., 0.)]);
        let bridge = Crossing { tunnel: false, kind: RoadKind::Main, line: vec![point(-55., 0.), point(55., 0.)] };
        let roads = vec![way(RoadKind::Tram, &[(-15., -120.), (-15., 120.)]), way(RoadKind::Main, &[(0., -120.), (0., 120.)]), way(RoadKind::Minor, &[(0., 24.), (65., 50.)])];
        let scenery = Scenery { roads, crossings: vec![bridge], ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0., Some(&scenery), &[], true);
        let [lat, lon] = point(-15., 0.);
        let at = route.to_local(lat, lon);
        let (cx, cz) = cell(at, CHUNK);
        let rail = world.scene.roads_in(cx, cz).find(|s| s.steel && to_segment(at, s.a, s.b) < 1.).unwrap();
        assert!(world.road_top(rail, at).unwrap() < 95.);
        let [lat, lon] = point(0., 24.);
        let joint = route.to_local(lat, lon);
        let levels: Vec<_> = world.strips_at(joint).filter(|s| to_segment(joint, s.a, s.b) < 1.).map(|s| world.road_top(s, joint).unwrap()).collect();
        assert!(levels.len() >= 2 && levels.iter().all(|y| (y - levels[0]).abs() < 0.01));
    }

    #[test]
    fn bridge_and_unmapped_intervals_keep_the_ridden_ribbon() {
        let route = route(&[(-150.0, 0.0), (150.0, 0.0)]);
        let bridge = Crossing { tunnel: false, kind: RoadKind::Main, line: vec![point(-55.0, 0.0), point(55.0, 0.0)] };
        let road = way(RoadKind::Main, &[(-150.0, 0.0), (150.0, 0.0)]);
        let scenery = Scenery { roads: vec![road], crossings: vec![bridge], ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
        assert_ne!(world.road().looks[30], ROAD_ON_MAP);
        assert!((world.rider_lift(30) + ROAD_LIFT - PAVEMENT_LIFT).abs() < 1e-6);

        let fallback = World::with_map_course(route, None, 0.0, None, &[], true);
        assert!(fallback.road().looks.iter().all(|&look| look != ROAD_ON_MAP));
    }
}
