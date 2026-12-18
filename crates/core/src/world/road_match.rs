//! Moves reliably matched parts of a GPX route onto the mapped road centre line.

use std::collections::HashMap;

#[cfg(test)]
use crate::gpx::build_route_with_step;
use crate::gpx::{resample_route, RawPoint, Route};

use super::scenery::{nearest_on_segment, resample, NearbyRoadDetails, RoadKind, Scenery};
use super::BicycleAccess;

type Point = (f64, f64);

const CELL: f64 = 20.0;
const REACH: f64 = 10.0;
const UNMATCHED: f64 = 8.0;
const SWITCH: f64 = 9.0;

#[derive(Clone, Copy)]
struct Segment {
    way: usize,
    /// Original way identified by local alignment, independent of vector tile splits.
    osm: Option<u64>,
    ends: [Point; 2],
    nodes: [Point; 2],
    oneway: bool,
    cycling: [RideDirection; 2],
    chainage: f64,
    loop_length: Option<f64>,
    structure: bool,
    /// Ground road supplying direction and access at this bridge's entry.
    approach: Option<usize>,
}

#[derive(Clone, Copy)]
struct Candidate {
    segment: Segment,
    direction: RideDirection,
    foot: Point,
    chainage: f64,
    lateral: f64,
}

struct Choice {
    candidate: Option<Candidate>,
    cost: f64,
    previous: usize,
}

fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn cell(p: Point) -> (i32, i32) {
    ((p.0 / CELL).floor() as i32, (p.1 / CELL).floor() as i32)
}

/// Only index junctions, keeping the lookup independent of the total road count.
/// Missing node lists retain the geometry fallback used for older map caches.
#[derive(Default)]
struct Topology<'a> {
    ways: HashMap<u64, Junctions<'a>>,
}

struct Junctions<'a> {
    points: HashMap<u64, Point>,
    turns: &'a [super::surface::Turn],
}

impl<'a> Topology<'a> {
    fn new(route: &Route, scenery: &'a Scenery) -> Self {
        let mut counts = HashMap::new();
        for way in &scenery.ways {
            for id in &way.network.nodes {
                *counts.entry(*id).or_insert(0usize) += 1;
            }
        }
        let mut ways = HashMap::new();
        for way in &scenery.ways {
            let Some(id) = way.osm_id else { continue };
            if way.network.nodes.is_empty() || way.network.nodes.len() != way.line.len() {
                continue;
            }
            let points = way.network.nodes.iter().zip(&way.line).filter(|(node, _)| counts[node] > 1).map(|(&node, p)| (node, route.to_local(p[0], p[1]))).collect();
            ways.insert(id, Junctions { points, turns: &way.network.turns });
        }
        Self { ways }
    }

    /// Some(false) is positive evidence against a transfer, even at a geometric crossing.
    fn connects(&self, from: Option<u64>, to: Option<u64>, near: impl Fn(Point) -> bool) -> Option<bool> {
        let (from, to) = (from?, to?);
        if from == to {
            return None;
        }
        let a = self.ways.get(&from)?;
        let b = self.ways.get(&to)?;
        Some(a.points.iter().any(|(&node, &p)| b.points.contains_key(&node) && near(p) && a.turns.iter().filter(|t| t.via == node).all(|t| t.only == (t.to == to))))
    }
}

fn transition(from: Option<Candidate>, to: Option<Candidate>, step: f64, topology: &Topology<'_>) -> f64 {
    match (from, to) {
        (None, None) => 0.0,
        (Some(a), Some(b)) => {
            if distance(a.foot, b.foot) > step * 2.4 {
                return f64::INFINITY;
            }
            let connected = topology.connects(a.segment.osm, b.segment.osm, |p| distance(a.foot, p) <= 2. * step && distance(b.foot, p) <= 2. * step);
            if connected == Some(false) {
                return f64::INFINITY;
            }
            if a.segment.way == b.segment.way {
                let delta = (a.chainage - b.chainage).abs();
                let delta = a.segment.loop_length.map_or(delta, |length| delta.min((length - delta).abs()));
                return if delta <= step * 2.4 { (delta - step).abs() * 0.3 } else { f64::INFINITY };
            }
            // Shared vertices at or close to the rider identify a junction. Parallel roads
            // merely close in plan view must not be joined by an invented segment.
            let connects = |left: Candidate, right: Candidate| {
                left.segment.nodes.iter().any(|&p| {
                    if distance(left.foot, p) > step * 2.0 || distance(right.foot, p) > step * 2.0 {
                        return false;
                    }
                    let [u, v] = right.segment.nodes;
                    if left.segment.structure || right.segment.structure {
                        distance(p, u).min(distance(p, v)) <= 1.0
                    } else {
                        // Tile simplification can omit the straight road's vertex at a T-junction.
                        distance(p, nearest_on_segment(p, u, v)) <= 1.0
                    }
                })
            };
            let junction = connected.unwrap_or_else(|| connects(a, b) || connects(b, a));
            if junction {
                1.0
            } else {
                f64::INFINITY
            }
        }
        _ => SWITCH,
    }
}

/// Tile fragments can run opposite to the original OSM way. Resolve both riding
/// directions once per piece and keep motor traffic direction for lane placement.
#[derive(Clone, Copy)]
struct RideDirection {
    access: Option<BicycleAccess>,
    network: bool,
    blocked: bool,
}

impl RideDirection {
    fn unrestricted(self) -> bool {
        !self.blocked && matches!(self.access, None | Some(BicycleAccess::Allowed))
    }
}

struct TaggedPiece<'a> {
    ends: [Point; 2],
    way: &'a super::MappedWay,
    kind: RoadKind,
}

type CyclingIndex<'a> = HashMap<(i32, i32), Vec<TaggedPiece<'a>>>;

fn cycling_index<'a>(route: &Route, scenery: &'a Scenery) -> CyclingIndex<'a> {
    let mut index = CyclingIndex::new();
    for way in scenery.ways.iter().filter(|w| w.highway == "busway" || w.cycling.is_some() || w.bicycle.is_some() || !w.network.is_empty()) {
        let Some(kind) = super::mvt::road_kind(&way.highway, false, false) else { continue };
        let local: Vec<_> = way.line.iter().map(|p| route.to_local(p[0], p[1])).collect();
        for pair in resample(&local, REACH).windows(2) {
            let [a, b] = [pair[0], pair[1]];
            let middle = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            index.entry(cell(middle)).or_default().push(TaggedPiece { ends: [a, b], way, kind });
        }
    }
    index
}

fn ride_directions(index: &CyclingIndex<'_>, kind: RoadKind, [a, b]: [Point; 2], middle: Point, oneway: bool, tile_access: Option<BicycleAccess>) -> (Option<u64>, [RideDirection; 2]) {
    let (cx, cz) = cell(middle);
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let mut nearest = 0.9;
    let mut detail = super::CyclingDetail::default();
    let mut general = tile_access;
    let mut busway = false;
    let mut indoor = false;
    let mut restricted = false;
    let mut osm = None;
    for x in cx - 1..=cx + 1 {
        for z in cz - 1..=cz + 1 {
            for piece in index.get(&(x, z)).into_iter().flatten().filter(|p| p.kind == kind) {
                let [u, v] = piece.ends;
                let (vx, vz) = (v.0 - u.0, v.1 - u.1);
                let dot = dx * vx + dz * vz;
                let d = distance(middle, nearest_on_segment(middle, u, v));
                if d > nearest || vx.hypot(vz) < 0.01 || dot.abs() < 0.95 * dx.hypot(dz) * vx.hypot(vz) {
                    continue;
                }
                nearest = d;
                osm = piece.way.osm_id;
                indoor = piece.way.network.indoor;
                restricted = piece.way.network.restricted;
                busway = piece.way.highway == "busway";
                general = piece.way.bicycle.or(tile_access);
                detail = piece.way.cycling.unwrap_or_default();
                if dot < 0. {
                    detail.access.reverse();
                    detail.route.reverse();
                    detail.oneway = detail.oneway.map(|n| -n);
                }
            }
        }
    }
    let directions = [0, 1].map(|i| {
        let access = detail.access[i].or(general);
        let wrong_way = match detail.oneway {
            Some(0) => false,
            Some(direction) => (direction == 1) != (i == 0),
            None => oneway && i == 1 && detail.access[i] != Some(BicycleAccess::Allowed),
        };
        let blocked = indoor
            || (restricted && access != Some(BicycleAccess::Allowed))
            || wrong_way
            || access == Some(BicycleAccess::Prohibited)
            || (busway && !matches!(access, Some(BicycleAccess::Allowed | BicycleAccess::Limited)));
        RideDirection { access, network: detail.route[i], blocked }
    });
    (osm, directions)
}

fn motor(segment: Segment, roads: &[&super::Road]) -> bool {
    !segment.structure && matches!(roads[segment.way].kind, RoadKind::Major | RoadKind::Main | RoadKind::Minor | RoadKind::Service)
}

/// Follow a matched arm towards a missing corner. Tile cuts may split a street
/// across several ways. Only continue along connected, aligned segments.
fn arm(start: Candidate, previous: Point, reverse: bool, roads: &[&super::Road], index: &HashMap<(i32, i32), Vec<Segment>>) -> Vec<Point> {
    let mut arm = vec![start.foot];
    let mut last = previous;
    let mut length = 0.0;
    while length < 60.0 {
        let p = *arm.last().unwrap();
        let (cx, cz) = cell(p);
        let mut best = None;
        let mut alignment = 0.85;
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                for &seg in index.get(&(x, z)).into_iter().flatten().filter(|s| motor(**s, roads)) {
                    let [a, b] = seg.nodes;
                    if distance(p, nearest_on_segment(p, a, b)) > 0.4 {
                        continue;
                    }
                    for (q, backwards) in [(a, true), (b, false)] {
                        if !seg.cycling[usize::from(backwards != reverse)].unrestricted() || distance(p, q) < 0.4 {
                            continue;
                        }
                        let cosine = ((p.0 - last.0) * (q.0 - p.0) + (p.1 - last.1) * (q.1 - p.1)) / (distance(p, last) * distance(p, q)).max(1e-8);
                        if cosine > alignment {
                            alignment = cosine;
                            best = Some(q);
                        }
                    }
                }
            }
        }
        let Some(next) = best else { break };
        length += distance(p, next);
        arm.push(next);
        last = p;
    }
    arm
}

/// Reconnect a short GPS shortcut only at a mapped vertex on both arms.
/// A transverse line crossing in plan alone is insufficient evidence.
fn corner(incoming: &[Point], outgoing: &[Point], connected: impl Fn(Point) -> bool) -> Option<Vec<Point>> {
    for (i, a) in incoming.windows(2).enumerate() {
        for (j, b) in outgoing.windows(2).enumerate() {
            for (p, other) in [(a[1], b), (b[1], a)] {
                if distance(p, nearest_on_segment(p, other[0], other[1])) > 0.6 || !connected(p) {
                    continue;
                }
                let mut path = incoming[..=i].to_vec();
                path.push(p);
                path.extend(outgoing[..=j].iter().rev());
                if path.windows(2).map(|w| distance(w[0], w[1])).sum::<f64>() <= 100.0 {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// Reconstructed junction nodes are exact map corners. Round a short
/// interval inside both mapped arms instead of pivoting about a node.
/// The quadratic midpoint cuts at most a quarter of the tangent length
/// from either arm, leaving room even on a narrow service road.
fn round_turn(path: &[Point], trim: f64) -> Vec<Point> {
    let mut out = vec![path[0]];
    for w in path.windows(3) {
        let (a, b, c) = (w[0], w[1], w[2]);
        let (before, after) = (distance(a, b), distance(b, c));
        let turn = ((b.0 - a.0) * (c.0 - b.0) + (b.1 - a.1) * (c.1 - b.1)) / (before * after);
        if !(-0.5..0.97).contains(&turn) {
            out.push(b);
            continue;
        }
        let along = trim.min(before * 0.5).min(after * 0.5);
        let incoming = ((a.0 - b.0) * along / before, (a.1 - b.1) * along / before);
        let outgoing = ((c.0 - b.0) * along / after, (c.1 - b.1) * along / after);
        for k in 0..=4 {
            let t = k as f64 / 4.;
            let (f, g) = ((1. - t) * (1. - t), t * t);
            out.push((b.0 + f * incoming.0 + g * outgoing.0, b.1 + f * incoming.1 + g * outgoing.1));
        }
    }
    out.push(*path.last().unwrap());
    out
}

/// A crossing tile omits access and traffic direction. Only use street
/// preference on a deck if its aligned approach supports that choice.
fn bridge_entry(index: &HashMap<(i32, i32), Vec<Segment>>, roads: &[&super::Road], kind: RoadKind, a: Point, b: Point) -> Option<usize> {
    let (cx, cz) = cell(a);
    let mut entry = None;
    for x in cx - 1..=cx + 1 {
        for z in cz - 1..=cz + 1 {
            for seg in index.get(&(x, z)).into_iter().flatten() {
                if seg.structure || roads[seg.way].kind != kind {
                    continue;
                }
                let [u, v] = seg.ends;
                let other = if distance(a, v) < 0.6 {
                    u
                } else if !seg.oneway && distance(a, u) < 0.6 {
                    v
                } else {
                    continue;
                };
                let dot = (a.0 - other.0) * (b.0 - a.0) + (a.1 - other.1) * (b.1 - a.1);
                if dot > 0.8 * distance(a, other) * distance(a, b) {
                    if entry.is_some_and(|i| i != seg.way) {
                        return None;
                    }
                    entry = Some(seg.way);
                }
            }
        }
    }
    entry
}

/// A track along the outer lane may lie closer to the sidewalk centre.
/// Treat a parallel slip road the same way near the branch. The sequence
/// matcher decides whether the whole stretch supports a change of way.
fn prefer_carriageway(p: Point, candidates: &mut [(Candidate, f64)], roads: &[&super::Road], details: &NearbyRoadDetails) {
    let competing_arm = |c: &Candidate| {
        let Some(i) = c.segment.approach else {
            return false;
        };
        match roads[i].kind {
            RoadKind::Footway => true,
            RoadKind::Minor | RoadKind::Service => !c.segment.structure && c.segment.oneway,
            RoadKind::Main => !c.segment.structure && c.segment.oneway && details.is_link(RoadKind::Main, c.segment.ends),
            _ => false,
        }
    };
    let Some(&(alt, alt_cost)) = candidates.iter().filter(|(c, _)| competing_arm(c)).min_by(|a, b| a.1.total_cmp(&b.1)) else { return };
    let alternative = roads[alt.segment.approach.unwrap()];
    let walking = alternative.kind == RoadKind::Footway;
    let alternative_half = if walking {
        details.mapped_width(RoadKind::Footway, alt.segment.ends).unwrap_or_else(|| RoadKind::Footway.width()) / 2.0
    } else {
        // At a fork a direct match to the link centre is stronger evidence
        // than a short ambiguous drift between the two road axes.
        0.9
    };
    let outside = distance(p, alt.foot) - alternative_half;
    if outside <= 0.0
        || alt.direction.access == Some(BicycleAccess::Allowed)
        || candidates.iter().any(|(c, cost)| !c.segment.structure && roads[c.segment.way].kind == RoadKind::Cycleway && *cost <= alt_cost)
    {
        return;
    }
    let eligible = |c: &Candidate| {
        let Some(i) = c.segment.approach else {
            return false;
        };
        if c.segment.way == alt.segment.way || c.segment.structure != alt.segment.structure || !c.direction.unrestricted() {
            return false;
        }
        match roads[i].kind {
            RoadKind::Major | RoadKind::Main => true,
            RoadKind::Minor | RoadKind::Service => walking,
            _ => false,
        }
    };
    let Some((road, cost)) = candidates.iter_mut().filter(|(c, _)| eligible(c)).min_by(|a, b| a.1.total_cmp(&b.1)) else { return };
    let [a, b] = road.segment.ends;
    let [u, v] = alt.segment.ends;
    let dot = (b.0 - a.0) * (v.0 - u.0) + (b.1 - a.1) * (v.1 - u.1);
    if dot.abs() < 0.95 * distance(a, b) * distance(u, v) {
        return;
    }
    let kind = roads[road.segment.approach.unwrap()].kind;
    let width = details.mapped_width(kind, road.segment.ends);
    let half = match width {
        Some(width) => width / 2.0,
        // A tile has no lane count. On an arterial, a parallel
        // sidewalk bounds the possible street width on the rider's side.
        // Keep this estimate local to matching, never to road rendering.
        None if walking && matches!(kind, RoadKind::Main | RoadKind::Major) && outside > 1.0 => {
            let separation = distance(road.foot, alt.foot);
            let between = distance(p, road.foot) + distance(p, alt.foot) <= separation + 0.3;
            if !between {
                return;
            }
            // Cap the estimate at the half-width of four ordinary lanes.
            (separation - 2.0 * alternative_half).clamp(kind.width() / 2.0, 6.75)
        }
        None => kind.width() / 2.0,
    };
    // Allow a curb-side measurement to miss the edge by at most half a
    // footway. A path with better surface support wins outside this band.
    let miss = (distance(p, road.foot) - half).max(0.0);
    // Independently simplified edges may disagree by a fraction of a
    // metre at a shared curb. Keep an unambiguous footway centre protected.
    if miss <= 0.9 && miss < outside + 0.5 {
        // Increase confidence with the distance off the alternative. Bound
        // the advantage so a single noisy observation cannot force a switch.
        *cost = cost.min((alt_cost - (outside - miss).clamp(0.5, 2.0)).max(0.0));
        if road.segment.oneway && walking && !road.segment.structure {
            // Keep the measured side inside the rendered street, allowing
            // room for the bike at the curb even with only coarse tile data.
            let limit = (width.unwrap_or_else(|| kind.width()) / 2.0 - 1.0).max(0.0);
            let across = ((p.0 - a.0) * (b.1 - a.1) - (p.1 - a.1) * (b.0 - a.0)) / distance(a, b);
            road.lateral = (-across).clamp(-limit, limit);
        }
    }
}

/// Two unmatched transitions are weak evidence for leaving a continuous
/// street or cycleway. Require a sustained run on an ordinary parallel walk.
/// A connected turn or a dedicated cycling alternative keeps its own match.
fn keep_connected_corridor(route: &Route, roads: &[&super::Road], details: &NearbyRoadDetails, rows: &[Vec<Choice>], matched: &mut [Option<Candidate>], topology: &Topology<'_>) {
    for start in 1..matched.len() - 1 {
        if matched[start].is_some() {
            continue;
        }
        let Some(mut previous) = matched[start - 1].filter(|c| !c.segment.structure && c.direction.unrestricted()) else { continue };
        let cycleway = roads[previous.segment.way].kind == RoadKind::Cycleway;
        if !cycleway && !motor(previous.segment, roads) {
            continue;
        }
        let through = |c: &Candidate| {
            if !c.direction.unrestricted() || c.segment.structure {
                return false;
            }
            if cycleway {
                roads[c.segment.way].kind == RoadKind::Cycleway
            } else {
                motor(c.segment, roads)
            }
        };
        let limit = (start + 1 + (120.0 / route.step) as usize).min(matched.len());
        let Some(end) = (start + 1..limit).find(|&i| matched[i].as_ref().is_some_and(through)) else { continue };
        if end < start + 3 || matched[end - 1].is_some() {
            continue;
        }
        let mut path = Vec::new();
        let mut walk_samples = 0;
        let mut parallel = 0;
        let mut on_walk = 0;
        for i in start..end {
            let at = (route.x[i], route.z[i]);
            if let Some(c) = matched[i] {
                if c.segment.structure || roads[c.segment.way].kind != RoadKind::Footway || c.direction.access.is_some() || c.direction.network {
                    break;
                }
                walk_samples += 1;
                let width = details.mapped_width(RoadKind::Footway, c.segment.ends).unwrap_or_else(|| RoadKind::Footway.width());
                if distance(at, c.foot) <= width / 2.0 {
                    on_walk += 1;
                }
            }
            let Some(next) = rows[i]
                .iter()
                .filter_map(|choice| choice.candidate)
                .filter(|c| through(c) && transition(Some(previous), Some(*c), route.step, topology).is_finite())
                .min_by(|a, b| distance(a.foot, at).total_cmp(&distance(b.foot, at)))
            else {
                break;
            };
            if let Some(walk) = matched[i] {
                let [a, b] = walk.segment.ends;
                let [u, v] = next.segment.ends;
                let dot = (b.0 - a.0) * (v.0 - u.0) + (b.1 - a.1) * (v.1 - u.1);
                if dot.abs() >= 0.9 * distance(a, b) * distance(u, v) {
                    parallel += 1;
                }
            }
            path.push(Some(next));
            previous = next;
        }
        let transient = (end - start) as f64 * route.step <= 45.0;
        // A curved approach or a short spur can disagree at the ends. Judge
        // the run as a whole; one oblique segment cannot veto a through road.
        if path.len() == end - start && parallel * 2 > walk_samples && (transient || on_walk * 2 < walk_samples) && transition(Some(previous), matched[end], route.step, topology).is_finite() {
            matched[start..end].copy_from_slice(&path);
        }
    }
}

/// Round a local kink without replacing the mapped bend by a chord.
fn ease_cycle_bend(a: Point, p: Point, b: Point, step: f64) -> Point {
    let v = ((a.0 + b.0) * 0.5 - p.0, (a.1 + b.1) * 0.5 - p.1);
    if distance(a, b) < step || distance(a, p).max(distance(b, p)) > 1.6 * step {
        return p;
    }
    let fraction = (0.65 / v.0.hypot(v.1).max(0.01)).min(0.5);
    (p.0 + fraction * v.0, p.1 + fraction * v.1)
}

/// Keeps the GPX wherever there is no supported way. None means the input route can be reused.
pub fn match_road(route: &Route, scenery: &Scenery) -> Option<(Route, Vec<bool>)> {
    match_road_with_preference(route, scenery, false)
}

/// Prefer cycling infrastructure only when the recorded line is ambiguous.
pub fn match_road_with_preference(route: &Route, scenery: &Scenery, prefer_bicycle: bool) -> Option<(Route, Vec<bool>)> {
    let point = |i| (route.x[i], route.z[i]);
    let mut index: HashMap<(i32, i32), Vec<Segment>> = HashMap::new();
    let cycling = cycling_index(route, scenery);
    let topology = Topology::new(route, scenery);
    let details = NearbyRoadDetails::new(route, &scenery.ways, &scenery.roads);
    let surface_roads: Vec<_> = scenery.roads.iter().filter(|r| !r.kind.is_rail()).collect();
    let roads = surface_roads.iter().map(|r| (&r.line, r.kind, r.oneway, r.bicycle, None));
    let crossings = scenery.crossings.iter().filter(|r| !r.kind.is_rail()).map(|r| (&r.line, r.kind, false, None, Some(r)));
    for (way, (line, kind, mut oneway, mut access, crossing)) in roads.chain(crossings).enumerate() {
        let local: Vec<_> = line.iter().map(|p| route.to_local(p[0], p[1])).collect();
        let structure = crossing.is_some();
        let approach = match crossing {
            None => Some(way),
            Some(span) if !span.tunnel && local.len() >= 2 => bridge_entry(&index, &surface_roads, span.kind, local[0], local[1]),
            _ => None,
        };
        if let Some(i) = approach.filter(|_| structure) {
            oneway = surface_roads[i].oneway;
            access = surface_roads[i].bicycle;
        }
        let loop_length = local.first().zip(local.last()).filter(|&(a, b)| distance(*a, *b) < 1.0).map(|_| local.windows(2).map(|pair| distance(pair[0], pair[1])).sum());
        let mut chainage = 0.0;
        for pair in local.windows(2) {
            let nodes = [pair[0], pair[1]];
            let length = distance(nodes[0], nodes[1]);
            if length < 0.01 {
                continue;
            }
            let pieces = (length / REACH).ceil() as usize;
            let at = |i| {
                let t = i as f64 / pieces as f64;
                (nodes[0].0 + (nodes[1].0 - nodes[0].0) * t, nodes[0].1 + (nodes[1].1 - nodes[0].1) * t)
            };
            for i in 0..pieces {
                let ends = [at(i), at(i + 1)];
                let middle = ((ends[0].0 + ends[1].0) / 2.0, (ends[0].1 + ends[1].1) / 2.0);
                let (osm, cycling) = ride_directions(&cycling, kind, ends, middle, oneway, access);
                index.entry(cell(middle)).or_default().push(Segment { way, osm, ends, nodes, oneway, cycling, chainage: chainage + distance(nodes[0], ends[0]), loop_length, structure, approach });
            }
            chainage += length;
        }
    }
    let mut rows: Vec<Vec<Choice>> = Vec::with_capacity(route.n);
    for i in 0..route.n {
        let p = point(i);
        let (before, after) = (point(i.saturating_sub(1)), point((i + 1).min(route.n - 1)));
        let heading = (after.0 - before.0, after.1 - before.1);
        let (cx, cz) = cell(p);
        let mut candidates: Vec<(Candidate, f64)> = Vec::new();
        for x in cx - 1..=cx + 1 {
            for z in cz - 1..=cz + 1 {
                for &segment in index.get(&(x, z)).into_iter().flatten() {
                    let [a, b] = segment.ends;
                    let delta = (b.0 - a.0, b.1 - a.1);
                    let cosine = (delta.0 * heading.0 + delta.1 * heading.1) / (distance(a, b) * distance(before, after)).max(1e-9);
                    let direction = segment.cycling[usize::from(cosine < 0.)];
                    let alignment = cosine.abs();
                    if direction.blocked || alignment < 0.65 {
                        continue;
                    }
                    let foot = nearest_on_segment(p, a, b);
                    let d = distance(p, foot);
                    if d <= REACH {
                        let chainage = segment.chainage + distance(a, foot);
                        // Relation membership can break a sub-metre tie. Never use it to
                        // waive restrictions or to pull a clear fix to another way.
                        let bonus = if direction.network && direction.unrestricted() { 0.35 } else { 0. };
                        let cost = d + 2.0 * (1.0 - alignment) + direction.access.map_or(0., BicycleAccess::match_penalty) - bonus;
                        candidates.push((Candidate { segment, direction, foot, chainage, lateral: 0.0 }, cost));
                    }
                }
            }
        }
        prefer_carriageway(p, &mut candidates, &surface_roads, &details);
        // A cycling preference can resolve a close choice, but must never
        // pull a reliable fix off a different centreline or bridge.
        if prefer_bicycle && !candidates.iter().any(|(c, _)| distance(p, c.foot) <= 0.9) {
            for (c, cost) in &mut candidates {
                let Some(way) = c.segment.approach else { continue };
                let kind = surface_roads[way].kind;
                let designated = kind == RoadKind::Cycleway || (kind.is_path() && c.direction.access == Some(BicycleAccess::Allowed));
                if c.direction.unrestricted() && (designated || c.direction.network) && distance(p, c.foot) <= 5.0 {
                    *cost -= 1.0;
                }
            }
        }
        let row: Vec<_> = std::iter::once((None, UNMATCHED))
            .chain(candidates.into_iter().map(|(c, cost)| (Some(c), cost)))
            .map(|(candidate, emission)| {
                let (previous, cost) = rows.last().map_or((0, 0.0), |choices| {
                    choices.iter().enumerate().map(|(j, choice)| (j, choice.cost + transition(choice.candidate, candidate, route.step, &topology))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap()
                });
                Choice { candidate, cost: emission + cost, previous }
            })
            .collect();
        rows.push(row);
    }
    let mut current = rows.last()?.iter().enumerate().min_by(|(_, a), (_, b)| a.cost.total_cmp(&b.cost))?.0;
    let mut matched = Vec::with_capacity(route.n);
    for row in rows.iter().rev() {
        matched.push(row[current].candidate);
        current = row[current].previous;
    }
    matched.reverse();
    if matched.iter().flatten().count() < 3 {
        return None;
    }

    keep_connected_corridor(route, &surface_roads, &details, &rows, &mut matched, &topology);

    // A fix at the mouth of a side street may be closer to that street.
    // Reject a brief detour only when the original track stays straight and
    // the same through way supports every intervening fix in travel order.
    for i in 1..matched.len() - 1 {
        let (Some(a), Some(side)) = (matched[i - 1], matched[i]) else { continue };
        if a.segment.way == side.segment.way || a.segment.structure || !motor(side.segment, &surface_roads) || !a.direction.unrestricted() {
            continue;
        }
        let end = (i + 1..matched.len().min(i + 1 + (10. / route.step) as usize)).find(|&j| !matched[j].is_some_and(|c| c.segment.way == side.segment.way));
        let Some((j, b)) = end.and_then(|j| matched[j].map(|b| (j, b))) else { continue };
        let span = (j + 1 - i) as f64 * route.step;
        if b.segment.way != a.segment.way || !b.direction.unrestricted() || distance(point(i - 1), point(j)) < 0.95 * span || !(0.8 * span..=1.15 * span).contains(&(b.chainage - a.chainage).abs()) {
            continue;
        }
        let replacement: Option<Vec<_>> = (i..j)
            .map(|k| {
                let along = a.chainage + (b.chainage - a.chainage) * (k + 1 - i) as f64 / (j + 1 - i) as f64;
                rows[k]
                    .iter()
                    .filter_map(|choice| choice.candidate)
                    .filter(|c| c.segment.way == a.segment.way && c.direction.unrestricted() && (c.chainage - along).abs() < 0.4 * route.step)
                    .min_by(|u, v| distance(u.foot, point(k)).total_cmp(&distance(v.foot, point(k))))
                    .map(Some)
            })
            .collect();
        if let Some(path) = replacement {
            matched[i..j].copy_from_slice(&path);
        }
    }

    // A turn may briefly snap to a crossing footway before losing the street.
    let mut turns = HashMap::new();
    for i in 1..matched.len() - 1 {
        let Some(a) = matched[i].filter(|c| c.direction.unrestricted() && motor(c.segment, &surface_roads)) else { continue };
        if matched[i + 1].is_some_and(|c| c.direction.unrestricted() && motor(c.segment, &surface_roads)) {
            continue;
        }
        let Some(prev) = matched[i - 1].filter(|c| c.segment.way == a.segment.way) else { continue };
        let end = (i + 1..(i + 2 + (45.0 / route.step) as usize).min(matched.len() - 1)).find(|&j| matched[j].is_some_and(|c| c.direction.unrestricted() && motor(c.segment, &surface_roads)));
        let Some(j) = end else { continue };
        let b = matched[j].unwrap();
        let Some(next) = matched[j + 1].filter(|c| c.segment.way == b.segment.way) else { continue };
        if matched[i + 1..j].iter().all(Option::is_some)
            || matched[i + 1..j]
                .iter()
                .flatten()
                .any(|c| c.segment.structure || surface_roads[c.segment.way].kind != RoadKind::Footway || c.direction.access == Some(BicycleAccess::Allowed) || c.direction.network)
        {
            continue;
        }
        // Recovery must not smooth over the same disconnected or forbidden
        // turn that the sequence matcher rejected.
        let connected = |node| topology.connects(a.segment.osm, b.segment.osm, |p| distance(p, node) <= 1.) != Some(false);
        // Within one way only reconnect consecutive edges at their own shared
        // vertex. Searching for another intersection could shortcut a hairpin.
        if a.segment.way == b.segment.way {
            if let Some(&node) = a.segment.nodes.iter().find(|p| b.segment.nodes.contains(p)) {
                let length = distance(a.foot, node) + distance(node, b.foot);
                if (length - (b.chainage - a.chainage).abs()).abs() < 0.1 && length <= 60.0 && a.segment.nodes != b.segment.nodes && connected(node) {
                    turns.insert(i, (j, vec![a.foot, node, b.foot]));
                }
            }
            continue;
        }
        let incoming = arm(a, prev.foot, false, &surface_roads, &index);
        let outgoing = arm(b, next.foot, true, &surface_roads, &index);
        if let Some(path) = corner(&incoming, &outgoing, connected) {
            turns.insert(i, (j, path));
        }
    }

    // A reconstructed junction already carries the rider through the gap.
    // Fading to raw fixes at its ends would create a second lateral turn.
    let mut missing: Vec<_> = matched.iter().map(Option::is_none).collect();
    for (&i, (j, _)) in &turns {
        missing[i..*j].fill(false);
    }

    // Fade back into GPX geometry near an unmatched stretch instead of shifting laterally in one sample.
    let mut points = Vec::with_capacity(route.n);
    let mut resume = 0;
    let mut supported_turns = Vec::new();
    let mut offsets = Vec::with_capacity(route.n);
    for (i, candidate) in matched.iter().enumerate() {
        if i < resume {
            continue;
        }
        if let Some((j, path)) = turns.get(&i) {
            let path = round_turn(path, 5.);
            supported_turns.extend(resample(&path, REACH));
            let length = path.windows(2).map(|w| distance(w[0], w[1])).sum::<f64>();
            let mut along = 0.0;
            for (k, &(x, z)) in path.iter().enumerate() {
                if k > 0 {
                    along += distance(path[k - 1], path[k]);
                }
                let (lat, lon) = route.to_lat_lon(x, z);
                let ele = route.ele[i] as f64 + (route.ele[*j] - route.ele[i]) as f64 * along / length.max(1e-6);
                offsets.push(0.0);
                points.push(RawPoint { lat, lon, ele: route.has_elevation.then_some(ele) });
            }
            resume = j + 1;
            continue;
        }
        let base = point(i);
        let (x, z) = candidate.map_or(base, |c| {
            // On a broad street a two-fix fade can pull the rider across
            // several lanes before the visual offset has room to grow. Match
            // its approach distance to the width of the incoming pavement.
            let gap = (1..8).find(|&offset| i.checked_sub(offset).is_some_and(|j| missing[j]) || missing.get(i + offset) == Some(&true));
            let blend = gap.map_or(1., |offset| {
                let span = if motor(c.segment, &surface_roads) {
                    let kind = surface_roads[c.segment.way].kind;
                    let width = details.mapped_width(kind, c.segment.ends).unwrap_or_else(|| kind.width());
                    (1.5 * width / route.step).ceil().clamp(3., 8.)
                } else {
                    3.
                };
                // Ease into a wide street without a heading step at the start of the blend.
                let t = (offset as f64 / span).min(1.);
                if span > 3. {
                    t * t * (3. - 2. * t)
                } else {
                    t
                }
            });
            let path = |v: Candidate| {
                !v.segment.structure && (surface_roads[v.segment.way].kind == RoadKind::Cycleway || (surface_roads[v.segment.way].kind.is_path() && v.direction.access == Some(BicycleAccess::Allowed)))
            };
            let mut foot = c.foot;
            if path(c) && i > 0 && i + 1 < matched.len() {
                if let (Some(a), Some(b)) = (matched[i - 1].filter(|&v| path(v)), matched[i + 1].filter(|&v| path(v))) {
                    foot = ease_cycle_bend(a.foot, c.foot, b.foot, route.step);
                }
            }
            (base.0 + (foot.0 - base.0) * blend, base.1 + (foot.1 - base.1) * blend)
        });
        // Taper at transitions and keep the visual shift off adjacent ways.
        let window = &matched[i.saturating_sub(2)..(i + 3).min(matched.len())];
        let lateral = candidate.map_or(0.0, |c| window.iter().flatten().filter(|other| other.segment.way == c.segment.way).map(|other| other.lateral).sum::<f64>() / window.len() as f64);
        offsets.push(lateral);
        let (lat, lon) = route.to_lat_lon(x, z);
        points.push(RawPoint { lat, lon, ele: route.has_elevation.then(|| route.ele[i] as f64) });
    }
    if route.closed {
        let last = points.len() - 1;
        points[last].lat = points[0].lat;
        points[last].lon = points[0].lon;
        offsets[last] = offsets[0];
    }
    let rebuilt = resample_route(&route.name, &points, route.step, Some(&offsets)).ok()?;
    // Matching/profile alignment only needs a local coverage mask within the modest snap distance.
    let mut support: HashMap<(i32, i32), Vec<Point>> = HashMap::new();
    for (i, m) in matched.iter().enumerate() {
        if m.is_some() {
            support.entry(cell(point(i))).or_default().push(point(i));
        }
    }
    for p in supported_turns {
        support.entry(cell(p)).or_default().push(p);
    }
    let mask = rebuilt
        .x
        .iter()
        .zip(&rebuilt.z)
        .map(|(&x, &z)| {
            let (lat, lon) = rebuilt.to_lat_lon(x, z);
            let p = route.to_local(lat, lon);
            let (cx, cz) = cell(p);
            (cx - 1..=cx + 1).any(|x| (cz - 1..=cz + 1).any(|z| support.get(&(x, z)).into_iter().flatten().any(|&q| distance(p, q) <= REACH)))
        })
        .collect();
    Some((rebuilt, mask))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{Road, RoadKind, World};
    use std::sync::Arc;

    fn point(x: f64, z: f64) -> [f64; 2] {
        [-z / 111_000.0, x / 111_000.0]
    }

    fn coast(coords: &[(f64, f64)]) -> Route {
        let points: Vec<_> = coords
            .iter()
            .map(|&(x, z)| {
                let [lat, lon] = point(x, z);
                RawPoint { lat, lon, ele: Some(100.0) }
            })
            .collect();
        build_route_with_step("test course", &points, 5.0).unwrap()
    }

    fn road(line: &[(f64, f64)]) -> Road {
        Road { kind: RoadKind::Main, oneway: false, bicycle: None, line: line.iter().map(|&(x, z)| point(x, z)).collect() }
    }

    fn bicycle_way(tags: serde_json::Value, z: f64, role: &str) -> Vec<crate::world::MappedWay> {
        crate::world::parse_ways(
            &serde_json::json!({"elements":[
                {"type":"relation","id":9,"tags":{"type":"route","route":"bicycle","network":"rcn"},
                    "members":[{"type":"way","ref":12,"role":role},{"type":"node","ref":13,"role":""}]},
                {"type":"way","id":12,"tags":tags,"geometry":[{"lat":-z/111000.,"lon":0.},{"lat":-z/111000.,"lon":220./111000.}]}
            ]})
            .to_string(),
        )
        .unwrap()
    }

    #[test]
    fn bicycle_membership_breaks_ties_but_cannot_replace_reliable_gps_or_access() {
        let path = |z| Road { kind: RoadKind::Footway, ..road(&[(0., z), (220., z)]) };
        let mut scene = Scenery { roads: vec![path(0.), path(6.)], ways: bicycle_way(serde_json::json!({"highway":"footway"}), 6., "forward"), ..Default::default() };
        let choose = |z, reverse, scene: &Scenery| {
            let mut line = [(0., z), (220., z)];
            if reverse {
                line.reverse();
            }
            let (r, _) = match_road(&coast(&line), scene).unwrap();
            -r.sample_at(120.).lat * 111000.
        };
        let cached: crate::world::MappedWay = serde_json::from_str(&serde_json::to_string(&scene.ways[0]).unwrap()).unwrap();
        assert_eq!(cached.osm_id, Some(12));
        assert_eq!(cached.cycling.unwrap().route, [true, false]);
        assert!((choose(2.9, false, &scene) - 6.).abs() < 0.1);
        assert!(choose(2.9, true, &scene).abs() < 0.1);
        assert!(choose(0.2, false, &scene).abs() < 0.1);
        scene.ways = bicycle_way(serde_json::json!({"highway":"footway","bicycle":"no"}), 6., "");
        assert!(choose(3.1, false, &scene).abs() < 0.1);
        scene.ways.clear();
        assert!(choose(2.9, false, &scene).abs() < 0.1);
    }

    #[test]
    fn indoor_and_private_shortcuts_require_an_outdoor_cycling_match() {
        let route = coast(&[(0., 1.), (220., 1.)]);
        let matches = |tags| {
            let scene = Scenery { roads: vec![road(&[(0., 0.), (220., 0.)])], ways: bicycle_way(tags, 0., ""), ..Default::default() };
            match_road(&route, &scene).is_some()
        };
        assert!(!matches(serde_json::json!({"highway":"secondary","access":"private"})));
        assert!(!matches(serde_json::json!({"highway":"secondary","bicycle":"private"})));
        assert!(!matches(serde_json::json!({"highway":"secondary","access":"no"})));
        assert!(!matches(serde_json::json!({"highway":"secondary","indoor":"yes","bicycle":"yes"})));
        assert!(matches(serde_json::json!({"highway":"secondary","access":"private","bicycle":"designated"})));
        assert!(matches(serde_json::json!({"highway":"secondary","access":"no","bicycle:forward":"yes"})));
        assert!(matches(serde_json::json!({"highway":"secondary","indoor":"no"})));
        assert!(!matches(serde_json::json!({"highway":"secondary","access":"yes","bicycle":"no"})));
    }

    fn junction(via: u64, restriction: serde_json::Value, target: u64) -> Scenery {
        let roads = vec![road(&[(-120., 0.), (0., 0.)]), road(&[(0., 0.), (0., 120.)])];
        let geometry = |road: &Road| road.line.iter().map(|p| serde_json::json!({"lat":p[0], "lon":p[1]})).collect::<Vec<_>>();
        let ways = crate::world::parse_ways(
            &serde_json::json!({"elements":[
                {"type":"way","id":10,"tags":{"highway":"primary"},"nodes":[1,2],"geometry":geometry(&roads[0])},
                {"type":"way","id":11,"tags":{"highway":"primary"},"nodes":[via,3],"geometry":geometry(&roads[1])},
                {"type":"relation","id":5,"tags":restriction,"members":[
                    {"type":"way","role":"from","ref":10},{"type":"node","role":"via","ref":2},{"type":"way","role":"to","ref":target}
                ]}
            ]})
            .to_string(),
        )
        .unwrap();
        Scenery { roads, ways, ..Default::default() }
    }

    #[test]
    fn only_a_shared_local_node_can_reconstruct_a_mapped_turn() {
        let raw = coast(&[(-120., 0.), (-20., 0.), (-10., 10.), (0., 20.), (0., 120.)]);
        let nearest = |scenery: &Scenery| {
            let (r, _) = match_road(&raw, scenery).unwrap();
            r.lat.iter().zip(&r.lon).map(|(lat, lon)| lat.hypot(*lon) * 111000.).fold(f64::INFINITY, f64::min)
        };
        let mut scene = junction(2, serde_json::json!({}), 11);
        assert!(nearest(&scene) < 4.);
        scene.ways[1].network.nodes[0] = 4;
        assert!(nearest(&scene) > 8.);
        scene.ways[1].network.nodes.clear();
        assert!(nearest(&scene) < 4.);
        let banned = junction(2, serde_json::json!({"type":"restriction","restriction":"no_right_turn"}), 11);
        assert!(nearest(&banned) > 8.);
    }

    #[test]
    fn turn_rules_are_directional_and_bicycle_specific() {
        let raw = coast(&[(-120., 0.), (0., 0.), (0., 120.)]);
        let allows = |tags, target| {
            let scene = junction(2, tags, target);
            let graph = Topology::new(&raw, &scene);
            assert_eq!(graph.connects(Some(11), Some(10), |_| true), Some(true));
            assert_eq!(graph.connects(Some(10), Some(11), |_| false), Some(false));
            graph.connects(Some(10), Some(11), |_| true).unwrap()
        };
        assert!(!allows(serde_json::json!({"type":"restriction","restriction":"no_right_turn"}), 11));
        assert!(allows(serde_json::json!({"type":"restriction","restriction":"no_right_turn","except":"bus; bicycle"}), 11));
        assert!(allows(serde_json::json!({"type":"restriction","restriction":"only_right_turn"}), 11));
        assert!(!allows(serde_json::json!({"type":"restriction","restriction":"only_straight_on"}), 12));
        assert!(!allows(serde_json::json!({"type":"restriction","restriction:bicycle":"no_right_turn"}), 11));
        assert!(allows(serde_json::json!({"type":"restriction","restriction":"no_right_turn","restriction:conditional":"no_right_turn @ (Mo)"}), 11));
    }

    #[test]
    fn contraflow_respects_osm_orientation_and_directional_restrictions() {
        let matches = |tags, reverse_tile: bool| {
            let mut street = Road { oneway: true, ..road(&[(0., 0.), (220., 0.)]) };
            if reverse_tile {
                street.line.reverse();
            }
            let scene = Scenery { roads: vec![street], ways: bicycle_way(tags, 0., ""), ..Default::default() };
            [match_road(&coast(&[(0., 0.), (220., 0.)]), &scene).is_some(), match_road(&coast(&[(220., 0.), (0., 0.)]), &scene).is_some()]
        };
        assert_eq!(matches(serde_json::json!({"highway":"secondary"}), false), [true, false]);
        assert_eq!(matches(serde_json::json!({"highway":"secondary","oneway:bicycle":"no"}), false), [true, true]);
        assert_eq!(matches(serde_json::json!({"highway":"secondary","cycleway":"opposite_lane"}), false), [true, true]);
        assert_eq!(matches(serde_json::json!({"highway":"secondary","oneway:bicycle":"-1"}), false), [false, true]);
        assert_eq!(matches(serde_json::json!({"highway":"secondary","oneway:bicycle":"yes"}), true), [true, false]);
        assert_eq!(matches(serde_json::json!({"highway":"secondary","oneway:bicycle":"no","bicycle:backward":"no"}), true), [true, false]);
        assert_eq!(matches(serde_json::json!({"highway":"secondary","bicycle":"no","bicycle:backward":"yes"}), false), [false, true]);
        assert_eq!(matches(serde_json::json!({"highway":"secondary","bicycle":"no","cycleway":"opposite"}), false), [false, false]);
    }

    #[test]
    fn resolves_parallel_footways_using_the_recorded_corridor() {
        let street = road(&[(0., 0.), (250., 0.)]);
        let sidewalk = Road { kind: RoadKind::Footway, ..road(&[(0., 10.), (250., 10.)]) };
        let tags = serde_json::json!({"elements":[{
            "tags":{"highway":"secondary","width":"13.5"},
            "geometry":[{"lat":0.0,"lon":0.0},{"lat":0.0,"lon":250.0/111000.0}]
        }]});
        let scene = Scenery { roads: vec![street.clone(), sidewalk.clone()], ways: crate::world::parse_ways(&tags.to_string()).unwrap(), ..Default::default() };
        let lateral = |z, scene: &Scenery| {
            let raw = coast(&[(0., z), (250., z)]);
            let (matched, _) = match_road(&raw, scene).unwrap();
            matched.sample_at(120.).lat * -111000.
        };
        // The near curb is 6.75 m from the road centre. The sidewalk is closer
        // by centreline distance, yet this track is on the motor pavement.
        assert!(lateral(6.4, &scene).abs() < 0.1);
        assert!((lateral(9.8, &scene) - 10.).abs() < 0.1);
        let mut tiles = scene.clone();
        tiles.ways.clear();
        tiles.roads[0].oneway = true;
        assert!(lateral(6.4, &tiles).abs() < 0.1);
        let mut wide = scene.clone();
        wide.roads[0].oneway = true;
        assert!(lateral(6.4, &wide).abs() < 0.1);
        assert!((lateral(9.8, &tiles) - 10.).abs() < 0.1);
        let mut narrow = tiles.clone();
        narrow.ways = crate::world::parse_ways(&tags.to_string().replace("13.5", "6.0")).unwrap();
        assert!((lateral(6.4, &narrow) - 10.).abs() < 0.1);
        let mut shared = scene.clone();
        shared.roads[1].bicycle = Some(BicycleAccess::Allowed);
        assert!((lateral(6.4, &shared) - 10.).abs() < 0.1);
        let mut broad_walk = scene.clone();
        broad_walk.roads[1].line = vec![point(0., 8.5), point(250., 8.5)];
        let mut tagged_walk = broad_walk.ways[0].clone();
        tagged_walk.highway = "footway".into();
        tagged_walk.width = Some(3.0);
        tagged_walk.line = broad_walk.roads[1].line.clone();
        broad_walk.ways.push(tagged_walk);
        assert!((lateral(7.1, &broad_walk) - 8.5).abs() < 0.1);
        let mut restricted = scene.clone();
        restricted.roads[0].bicycle = Some(BicycleAccess::UseSidepath);
        assert!((lateral(6.4, &restricted) - 10.).abs() < 0.1);
        let mut opposite = scene.clone();
        opposite.roads[0].oneway = true;
        opposite.roads[0].line.reverse();
        assert!((lateral(6.4, &opposite) - 10.).abs() < 0.1);
        let mut bike = scene.clone();
        bike.roads[1].kind = RoadKind::Cycleway;
        assert!((lateral(6.4, &bike) - 10.).abs() < 0.1);
        let mut reversed = scene.clone();
        reversed.roads.reverse();
        assert!(lateral(6.4, &reversed).abs() < 0.1);
    }

    #[test]
    fn one_way_offset_follows_the_recording_without_moving_the_road() {
        for side in [-1., 1.] {
            let raw = coast(&[(0., 6.4 * side), (250., 6.4 * side)]);
            let street = Road { oneway: true, ..road(&[(0., 0.), (250., 0.)]) };
            let sidewalk = Road { kind: RoadKind::Footway, ..road(&[(0., 10. * side), (250., 10. * side)]) };
            let scene = Scenery { roads: vec![street, sidewalk], ..Default::default() };
            let (matched, _) = match_road(&raw, &scene).unwrap();
            assert!(matched.sample_at(120.).lat.abs() < 1e-7);
            let world = World::with_map_course(Arc::new(matched), None, 0., Some(&scene), &[], true);
            let offset = world.rider_offset(24);
            assert!(offset * side > 2.0 && offset.abs() < 3.0);
            assert_eq!(world.with_left_traffic(true).rider_offset(24), offset);
        }
    }

    #[test]
    fn stays_on_an_arterial_through_a_short_sidewalk_drift() {
        let raw = coast(&[(0., 0.), (35., 0.), (70., 6.4), (180., 6.4), (215., 0.), (250., 0.)]);
        let street = road(&[(0., 0.), (250., 0.)]);
        let sidewalk = Road { kind: RoadKind::Footway, ..road(&[(0., 10.), (250., 10.)]) };
        let scene = Scenery { roads: vec![street, sidewalk], ..Default::default() };
        let (matched, _) = match_road(&raw, &scene).unwrap();
        assert!(matched.lat.iter().all(|lat| lat.abs() * 111000. < 0.1));

        // Sustained evidence on the path must still win, even in the middle
        // of a ride which starts and ends on the carriageway.
        let walk = coast(&[(0., 0.), (55., 0.), (90., 9.9), (160., 9.9), (195., 0.), (250., 0.)]);
        let (matched, _) = match_road(&walk, &scene).unwrap();
        assert!((matched.sample_at(120.).lat * -111000. - 10.).abs() < 0.1);
    }

    #[test]
    fn short_unconnected_sidewalk_does_not_create_two_artificial_crossings() {
        let raw = coast(&[(0., 0.), (65., 0.), (80., 5.8), (150., 5.8), (165., 0.), (250., 0.)]);
        let street = road(&[(0., 0.), (250., 0.)]);
        let sidewalk = Road { kind: RoadKind::Footway, ..road(&[(60., 7.), (170., 7.)]) };
        let scene = Scenery { roads: vec![street, sidewalk], ..Default::default() };
        let (matched, _) = match_road(&raw, &scene).unwrap();
        assert!(matched.sample_at(110.).lat.abs() < 1e-7);
        let mut wide = scene.clone();
        let reply =
            serde_json::json!({"elements":[{"tags":{"highway":"footway","width":"4"},"geometry":wide.roads[1].line.iter().map(|p| serde_json::json!({"lat":p[0],"lon":p[1]})).collect::<Vec<_>>()}]});
        wide.ways = crate::world::parse_ways(&reply.to_string()).unwrap();
        let (on_walk, _) = match_road(&raw, &wide).unwrap();
        assert!((on_walk.sample_at(110.).lat * -111000. - 7.).abs() < 0.1);
    }

    #[test]
    fn cycle_bends_stay_near_their_mapped_vertex_and_keep_hairpins() {
        let p = (0., 0.);
        let bend = ease_cycle_bend((-5., 0.), p, (0., 5.), 5.);
        assert!(bend.0 < 0. && bend.1 > 0. && distance(bend, p) <= 0.651);
        assert_eq!(bend, ease_cycle_bend((0., 5.), p, (-5., 0.), 5.));
        assert_eq!(ease_cycle_bend((-5., 0.), p, (-4., 1.), 5.), p);
        assert_eq!(ease_cycle_bend((-5., 0.), p, (0., 15.), 5.), p);
    }

    #[test]
    fn brief_drift_at_a_side_street_does_not_leave_and_rejoin_the_same_road() {
        let main = road(&[(0., 0.), (100., 0.), (220., 0.)]);
        let branch = Road { kind: RoadKind::Minor, ..road(&[(100., 0.), (140., 28.)]) };
        let scene = Scenery { roads: vec![main, branch], ..Default::default() };
        for reverse in [false, true] {
            let mut line = [(0., 3.7), (220., 3.7)];
            if reverse {
                line.reverse();
            }
            let (r, _) = match_road(&coast(&line), &scene).unwrap();
            assert!(r.lat.iter().all(|lat| lat.abs() * 111195. < 0.1));
        }
    }

    #[test]
    fn short_oblique_ends_do_not_break_a_parallel_corridor() {
        let street = road(&[(0., 0.), (250., 0.)]);
        let sidewalk = Road { kind: RoadKind::Footway, ..road(&[(60., 11.), (70., 7.), (142., 7.), (154., 13.)]) };
        let scene = Scenery { roads: vec![street, sidewalk], ..Default::default() };
        for reverse in [false, true] {
            let mut line = [(0., 0.), (55., 0.), (75., 5.8), (150., 5.8), (165., 0.), (250., 0.)];
            if reverse {
                line.reverse();
            }
            let (r, _) = match_road(&coast(&line), &scene).unwrap();
            assert!(r.sample_at(120.).lat.abs() < 1e-7);
        }
    }

    #[test]
    fn short_drift_onto_a_disconnected_parallel_walk_preserves_the_corridor_in_both_directions() {
        for kind in [RoadKind::Main, RoadKind::Cycleway] {
            let through = Road { kind, ..road(&[(0., 0.), (250., 0.)]) };
            let walk = Road { kind: RoadKind::Footway, ..road(&[(0., 9.), (250., 9.)]) };
            let scene = Scenery { roads: vec![through, walk], ..Default::default() };
            let mut shared = scene.clone();
            shared.roads[1].bicycle = Some(BicycleAccess::Allowed);
            for reverse in [false, true] {
                let mut fixes = [(0., 0.), (85., 0.), (100., 9.), (130., 9.), (145., 0.), (250., 0.)];
                if reverse {
                    fixes.reverse();
                }
                let raw = coast(&fixes);
                let (matched, _) = match_road(&raw, &scene).unwrap();
                assert!(matched.lat.iter().all(|lat| lat.abs() * 111000. < 0.1), "{kind:?}, reversed={reverse}");
                // The same trace has enough evidence to follow a shared path.
                let (shared_path, _) = match_road(&raw, &shared).unwrap();
                assert!(shared_path.lat.iter().any(|lat| lat.abs() * 111000. > 8.9));
            }
        }
    }

    #[test]
    fn connected_departure_onto_a_cycleway_is_preserved_in_both_directions() {
        let street = road(&[(0., 0.), (100., 0.), (250., 0.)]);
        let cycleway = Road { kind: RoadKind::Cycleway, ..road(&[(100., 0.), (125., 6.), (250., 6.)]) };
        let scene = Scenery { roads: vec![street, cycleway], ..Default::default() };
        for reverse in [false, true] {
            let mut line = [(0., 0.), (100., 0.), (125., 6.), (250., 6.)];
            if reverse {
                line.reverse();
            }
            let (matched, _) = match_road(&coast(&line), &scene).unwrap();
            let at = |d| -matched.sample_at(if reverse { matched.total - d } else { d }).lat * 111000.;
            assert!(at(60.).abs() < 0.1 && (at(190.) - 6.).abs() < 0.1);
        }
    }

    #[test]
    fn bicycle_preference_only_breaks_close_legal_choices() {
        let street = road(&[(0., 0.), (220., 0.)]);
        let cycleway = Road { kind: RoadKind::Cycleway, ..road(&[(0., 6.), (220., 6.)]) };
        let mut scene = Scenery { roads: vec![street, cycleway], ..Default::default() };
        let choose = |z, prefer, map: &Scenery| {
            let (matched, _) = match_road_with_preference(&coast(&[(0., z), (220., z)]), map, prefer).unwrap();
            -matched.sample_at(120.).lat * 111000.
        };
        assert!(choose(2.6, false, &scene).abs() < 0.1);
        assert!((choose(2.6, true, &scene) - 6.).abs() < 0.1);
        assert!(choose(0.1, true, &scene).abs() < 0.1);
        scene.roads[1].bicycle = Some(BicycleAccess::Prohibited);
        assert!(choose(2.6, true, &scene).abs() < 0.1);
    }

    #[test]
    fn keeps_the_through_street_unless_the_track_departs_on_the_link() {
        let street = road(&[(0., 0.), (65., 0.), (250., 0.)]);
        let link = Road { oneway: true, ..road(&[(65., 0.), (85., 5.), (130., 5.), (220., 55.)]) };
        let through = coast(&[(0., 0.), (65., 0.), (85., 3.8), (130., 3.8), (160., 0.), (250., 0.)]);
        let exit = coast(&[(0., 0.), (65., 0.), (85., 4.8), (130., 4.8), (220., 55.)]);
        let geometry: Vec<_> = link.line.iter().map(|p| serde_json::json!({"lat":p[0], "lon":p[1]})).collect();
        let reply = serde_json::json!({"elements": [{"tags":{"highway":"secondary_link", "oneway":"yes", "lanes":"1"}, "geometry":geometry}]});
        let mut scene = Scenery { roads: vec![street, link], ways: crate::world::parse_ways(&reply.to_string()).unwrap(), ..Default::default() };
        for kind in [RoadKind::Main, RoadKind::Minor] {
            scene.roads[1].kind = kind;
            let (matched, _) = match_road(&through, &scene).unwrap();
            assert!(matched.lat.iter().all(|lat| lat.abs() * 111000. < 0.1));
            let (matched, _) = match_road(&exit, &scene).unwrap();
            assert!((matched.sample_at(110.).lat * -111000. - 5.).abs() < 0.1);
            assert!(matched.lat.last().unwrap() * -111000. > 53.);
        }
    }

    #[test]
    fn bridge_uses_its_connected_street_and_respects_the_opposite_stream() {
        use crate::world::Crossing;
        let mut scene = Scenery::default();
        for (z, kind) in [(0., RoadKind::Main), (7., RoadKind::Footway)] {
            let oneway = kind == RoadKind::Main;
            for (a, b) in [(0., 80.), (180., 260.)] {
                scene.roads.push(Road { kind, oneway, ..road(&[(a, z), (b, z)]) });
            }
            scene.crossings.push(Crossing { kind, tunnel: false, line: vec![point(80., z), point(180., z)] });
        }
        let raw = coast(&[(0., 0.), (65., 4.1), (195., 4.1), (260., 0.)]);
        let (matched, _) = match_road(&raw, &scene).unwrap();
        assert!(matched.sample_at(130.).lat.abs() * 111000. < 0.1);
        let opposite = coast(&[(260., 4.1), (0., 4.1)]);
        let (matched, _) = match_road(&opposite, &scene).unwrap();
        assert!((matched.sample_at(130.).lat * -111000. - 7.).abs() < 0.1);
    }

    #[test]
    fn keeps_an_imported_route_off_a_bus_only_centre_carriageway() {
        let raw = coast(&[(0., 0.), (220., 0.)]);
        let bus = Road { kind: RoadKind::Minor, ..road(&[(0., 0.), (220., 0.)]) };
        let east = Road { oneway: true, ..road(&[(0., 4.), (220., 4.)]) };
        let west = Road { oneway: true, ..road(&[(220., -5.), (0., -5.)]) };
        let tags = |bicycle| {
            serde_json::json!({"elements": [{
                "tags": {"highway": "busway", "lanes": "2", "bicycle": bicycle, "surface": "asphalt"},
                "geometry": [{"lat":0., "lon":0.}, {"lat":0., "lon":220. / 111_000.}]
            }]})
            .to_string()
        };
        let ways = crate::world::parse_ways(&tags("no")).unwrap();
        let scenery = Scenery { roads: vec![bus.clone(), east, west], ways: ways.clone(), ..Default::default() };
        let (chosen, _) = match_road(&raw, &scenery).unwrap();
        assert!((chosen.sample_at(100.).lat * -111_000.0 - 4.0).abs() < 0.1);

        let lone_busway = Scenery { roads: vec![bus], ways, ..Default::default() };
        assert!(match_road(&raw, &lone_busway).is_none());
        let permitted = Scenery { ways: crate::world::parse_ways(&tags("yes")).unwrap(), ..scenery };
        let (chosen, _) = match_road(&raw, &permitted).unwrap();
        assert!(chosen.sample_at(100.).lat.abs() < 1e-7);
    }

    #[test]
    fn road_ride_shows_a_divider_between_two_mapped_oneway_lanes_unless_unmarked() {
        let route = Arc::new(coast(&[(0., 0.), (220., 0.)]));
        let mapped = |paint| {
            crate::world::parse_ways(
                &serde_json::json!({"elements": [{
                    "tags": {"highway": "secondary", "oneway": "yes", "lanes": "2", "surface": "asphalt", "lane_markings": paint},
                    "geometry": [{"lat":0., "lon":0.}, {"lat":0., "lon":220. / 111_000.}]
                }]})
                .to_string(),
            )
            .unwrap()
        };
        let road = Road { oneway: true, ..road(&[(0., 0.), (220., 0.)]) };
        let scenery = Scenery { roads: vec![road], ways: mapped(""), ..Default::default() };
        let world = World::with_map_course(route.clone(), None, 0.0, Some(&scenery), &[], true);
        assert!(world.scene.marked[20]);
        assert!((world.half_width(20) * 2.0 - 7.0).abs() < 0.01);
        let unmarked = Scenery { ways: mapped("no"), ..scenery };
        let world = World::with_map_course(route, None, 0.0, Some(&unmarked), &[], true);
        assert!(!world.scene.marked[20]);
    }

    #[test]
    fn stays_on_the_connected_road_through_noisy_points_and_a_junction() {
        let raw = coast(&[(0., 0.), (40., 1.), (57., 6.), (67., 6.), (80., 1.), (140., 0.), (143., 40.), (140., 100.)]);
        let roads = vec![road(&[(0., 0.), (185., 0.)]), road(&[(140., 0.), (140., 105.)]), road(&[(0., 10.), (140., 10.)])];
        let (route, matched) = match_road(&raw, &Scenery { roads, ..Default::default() }).unwrap();
        let metre = |i| route.lon[i] * 111_000.0;
        let level = |i| route.lat[i] * -111_000.0;
        assert!(matched.iter().filter(|&&m| m).count() > route.n * 9 / 10);
        assert!((0..route.n).filter(|&i| (25.0..112.0).contains(&metre(i))).all(|i| level(i).abs() < 1.0));
        assert!((0..route.n).filter(|&i| level(i) > 22.0).all(|i| (metre(i) - 140.0).abs() < 1.0));
    }

    #[test]
    fn rounded_connector_stays_on_its_arms_in_both_directions() {
        for reverse in [false, true] {
            let mut path = [(-20., 0.), (0., 0.), (0., 20.)];
            if reverse {
                path.reverse();
            }
            let arc = round_turn(&path, 5.);
            assert_eq!(arc.first(), path.first());
            assert_eq!(arc.last(), path.last());
            assert!(arc.iter().all(|&(x, z)| x.abs().min(z.abs()) <= 1.25));
            assert!(arc.iter().all(|&p| distance(p, (0., 0.)) > 1.));
            for w in arc.windows(3) {
                let (a, b, c) = (w[0], w[1], w[2]);
                let dot = (b.0 - a.0) * (c.0 - b.0) + (b.1 - a.1) * (c.1 - b.1);
                assert!(dot > 0.85 * distance(a, b) * distance(b, c));
            }
        }
        let hairpin = [(-30., 0.), (0., 0.), (-30., 1.)];
        assert_eq!(round_turn(&hairpin, 5.), hairpin);
    }

    #[test]
    fn connects_a_cut_corner_through_a_split_side_street() {
        let raw = coast(&[(-120., 0.), (-20., 0.), (-12., 5.), (-9., 12.), (-7., 28.), (0., 36.), (0., 130.)]);
        let roads = vec![road(&[(-120., 0.), (-8., 0.), (100., 0.)]), road(&[(0., 0.), (0., 20.)]), road(&[(0., 20.), (0., 150.)])];
        let (route, _) = match_road(&raw, &Scenery { roads, ..Default::default() }).unwrap();
        assert!(route.lat.iter().zip(&route.lon).any(|(lat, lon)| lat.hypot(*lon) * 111000. < 3.));
    }

    #[test]
    fn keeps_an_internal_bend_on_the_same_service_way() {
        let raw = coast(&[(-120., 0.), (-15., 0.), (-8., 8.), (0., 18.), (0., 130.)]);
        let roads = vec![road(&[(-120., 0.), (0., 0.), (0., 150.)])];
        let (route, _) = match_road(&raw, &Scenery { roads, ..Default::default() }).unwrap();
        assert!(route.lat.iter().zip(&route.lon).any(|(lat, lon)| lat.hypot(*lon) * 111000. < 3.));
    }

    #[test]
    fn retains_the_gpx_when_a_route_leaves_the_network() {
        let raw = coast(&[(0., 0.), (100., 1.), (130., 25.), (195., 40.), (250., 40.)]);
        let roads = vec![road(&[(0., 0.), (260., 0.)])];
        let (route, matched) = match_road(&raw, &Scenery { roads, ..Default::default() }).unwrap();
        assert_eq!(matched.last(), Some(&false));
        assert!((route.lat.last().unwrap() * -111_000.0 - 40.0).abs() < 1.0);
    }

    #[test]
    fn a_single_hairpin_way_cannot_jump_between_its_arms() {
        let same_way = Segment {
            way: 7,
            osm: None,
            ends: [(0.0, 0.0), (10.0, 0.0)],
            nodes: [(0.0, 0.0), (10.0, 0.0)],
            oneway: false,
            cycling: [RideDirection { access: None, network: false, blocked: false }; 2],
            chainage: 0.0,
            loop_length: None,
            structure: false,
            approach: Some(7),
        };
        let from = Candidate { segment: same_way, direction: same_way.cycling[0], foot: (3.0, 0.0), chainage: 3.0, lateral: 0.0 };
        let adjacent_arm = Candidate { foot: (4.0, 3.0), chainage: 83.0, ..from };
        assert!(transition(Some(from), Some(adjacent_arm), 5.0, &Topology::default()).is_infinite());
        let next = Candidate { foot: (8.0, 0.0), chainage: 8.0, ..from };
        assert!(transition(Some(from), Some(next), 5.0, &Topology::default()).is_finite());
    }

    #[test]
    fn road_ride_removes_only_the_race_barriers() {
        let route = Arc::new(coast(&[(0., 0.), (180., 0.)]));
        let world = World::new(route, None, 0.0);
        assert!(!world.barriers().is_empty());
        assert!(world.with_road_ride(true).barriers().is_empty());
    }
}

#[cfg(test)]
mod junction_tests {
    use super::*;
    use crate::world::{Crossing, Dem, Road, RoadKind, World, TILE};
    use std::sync::Arc;

    #[test]
    fn level_junctions_meet_the_ridden_profile_under_a_separate_bridge() {
        let start = RawPoint { lat: 45.0, lon: 7.0, ele: Some(100.0) };
        let end = RawPoint { lat: 45.0, lon: 7.006, ele: Some(100.0) };
        let route = Arc::new(build_route_with_step("open road", &[start, end], 5.0).unwrap());
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let roads = vec![
            Road { kind: RoadKind::Main, oneway: false, bicycle: None, line: vec![geo(-235.0, 0.0), geo(0.0, 0.0), geo(235.0, 0.0)] },
            Road { kind: RoadKind::Minor, oneway: false, bicycle: None, line: vec![geo(0.0, 0.0), geo(0.0, 60.0)] },
        ];
        let crossings = vec![Crossing { kind: RoadKind::Main, tunnel: false, line: vec![geo(55.0, -55.0), geo(55.0, 55.0)] }];
        let (zoom, keys) = Dem::plan(&route).unwrap();
        let mut dem = Dem::new(zoom);
        let pixels = [128_u8, 100, 0].repeat(TILE * TILE);
        for key in keys {
            assert!(dem.insert_rgb(key, &pixels, 3));
        }
        let scenery = Scenery { roads, crossings, ..Default::default() };
        let world = World::with_map_course(route, Some(dem), 0.0, Some(&scenery), &[], true);
        assert!(world.scene.overbridges.iter().any(|b| b.deck > 104.0));
        let ground = world.chunk(0, 0);
        assert!(ground.roads.positions.chunks_exact(3).any(|p| p[0].abs() < 3.0 && (2.5..5.5).contains(&p[2]) && (p[1] - 100.07).abs() < 0.12));
        assert!(world.road().positions.chunks_exact(3).any(|p| (p[1] - 100.07).abs() < 0.01));
    }
}
