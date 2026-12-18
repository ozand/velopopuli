//! Route-wide water surfaces. Fit the channel once, before terrain chunks
//! or quay walls are built, so a DEM sample on a bridge cannot raise the river.
use std::collections::HashMap;

use super::buildings::inside;
use super::scenery::{crossing, nearest_on_segment, resample, to_segment};
use super::water_clip::Banks;
use super::{AreaKind, HeightField, InfrastructureKind, Scenery, WaterwayKind, CHUNK, WATER_DROP};
use crate::gpx::Route;

type Point = (f64, f64);
type Cell = (i32, i32);

#[derive(Default)]
pub(super) struct WaterLevels {
    pub(super) banks: Banks,
    areas: Vec<Body>,
    segments: Vec<Segment>,
    reaches: Vec<std::ops::Range<usize>>,
    nearby: HashMap<Cell, Vec<usize>>,
}

struct Body {
    lake: f64,
    channels: Vec<usize>,
}

struct Segment {
    a: Point,
    b: Point,
    start: f64,
    end: f64,
}

fn distance(a: Point, b: Point) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn cell((x, z): Point) -> Cell {
    ((x / CHUNK).floor() as i32, (z / CHUNK).floor() as i32)
}

fn lower_quartile(samples: &mut [f64]) -> f64 {
    samples.sort_unstable_by(f64::total_cmp);
    samples[samples.len() / 4]
}

// Resolve a reach's direction from the terrain, since tile fragments may be
// reversed. Use a robust local bed estimate, then project it onto a monotone
// profile. The return pass spreads isolated drops over the upstream approach.
fn fit(points: &[Point], ground: &impl Fn(Point) -> f64) -> Vec<f64> {
    let bed: Vec<_> = points.iter().map(|&p| ground(p) - WATER_DROP).collect();
    let mut heights: Vec<_> = (0..points.len())
        .map(|i| {
            let range = i.saturating_sub(4)..(i + 5).min(points.len());
            lower_quartile(&mut bed[range].to_vec())
        })
        .collect();
    let n = points.len();
    let uphill = heights[0] < heights[n - 1];
    let length = points.windows(2).map(|p| distance(p[0], p[1])).sum::<f64>();
    // A sustained descent is evidence for a steeper channel. A short noisy
    // fragment alone cannot justify a steep gradient through an urban reach.
    let grade = (1.5 * (heights[n - 1] - heights[0]).abs() / length.max(250.)).max(0.003);
    if uphill {
        heights.reverse();
    }
    for i in 1..n {
        heights[i] = heights[i].min(heights[i - 1]);
    }
    for i in (0..n - 1).rev() {
        let j = if uphill { n - i - 2 } else { i };
        heights[i] = heights[i].min(heights[i + 1] + grade * distance(points[j], points[j + 1]));
    }
    if uphill {
        heights.reverse();
    }
    heights
}

// Follow degree-two continuations only. Do not select an arbitrary downstream
// branch at a confluence or cross an explicit gap in the mapped river.
fn chains(mut lines: Vec<Vec<Point>>) -> Vec<Vec<Point>> {
    let key = |p: Point| ((p.0 * 2.).round() as i32, (p.1 * 2.).round() as i32);
    let mut ends: HashMap<_, Vec<usize>> = HashMap::new();
    for (i, line) in lines.iter().enumerate() {
        for p in [line[0], *line.last().unwrap()] {
            ends.entry(key(p)).or_default().push(i);
        }
    }
    let mut result = Vec::new();
    for i in 0..lines.len() {
        if lines[i].is_empty() {
            continue;
        }
        let mut line = std::mem::take(&mut lines[i]);
        for _ in 0..2 {
            line.reverse();
            loop {
                let end = key(*line.last().unwrap());
                let Some(ids) = ends.get(&end).filter(|v| v.len() == 2) else { break };
                let Some(&j) = ids.iter().find(|&&j| !lines[j].is_empty()) else { break };
                let mut next = std::mem::take(&mut lines[j]);
                if key(next[0]) != end {
                    next.reverse();
                }
                line.extend(next.into_iter().skip(1));
            }
        }
        result.push(line);
    }
    result
}

fn separated(a: Point, b: Point, breaks: &[Vec<Point>]) -> bool {
    let mid = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
    breaks.iter().any(|wall| match wall.as_slice() {
        [p] => to_segment(*p, a, b) < 3.,
        _ => wall.windows(2).any(|w| crossing(a, b, w[0], w[1]).is_some() || to_segment(mid, w[0], w[1]) < 1.),
    })
}

impl WaterLevels {
    pub(super) fn new(route: &Route, field: &HeightField, scenery: &Scenery) -> Self {
        if !field.has_dem() {
            return Self::default();
        }
        let local = |line: &[[f64; 2]]| line.iter().map(|&[lat, lon]| route.to_local(lat, lon)).collect::<Vec<_>>();
        let mut bodies = Vec::new();
        for area in scenery.areas.iter().filter(|a| a.kind == AreaKind::Water) {
            let rings: Vec<_> = area.rings.iter().filter(|r| r.len() >= 3).map(|r| local(r)).collect();
            // Shortbread can pack disconnected ponds and islands into one feature.
            let depth: Vec<_> = rings.iter().enumerate().map(|(i, r)| rings.iter().enumerate().filter(|(j, o)| *j != i && inside(o, r[0].0, r[0].1)).count()).collect();
            for (i, ring) in rings.iter().enumerate().filter(|(i, _)| depth[*i] % 2 == 0) {
                let mut body = vec![ring.clone()];
                body.extend(rings.iter().enumerate().filter(|(j, r)| depth[*j] == depth[i] + 1 && inside(ring, r[0].0, r[0].1)).map(|(_, r)| r.clone()));
                bodies.push(body);
            }
        }
        let lines = scenery.waterways.iter().filter(|s| s.kind != WaterwayKind::Stream && s.line.len() >= 2).map(|s| local(&s.line)).collect();
        let breaks: Vec<_> = scenery.infrastructure.iter().filter(|f| f.kind == InfrastructureKind::HydraulicBreak).map(|f| local(&f.line)).collect();
        Self::build(bodies, lines, &breaks, |p| field.roadbed_ground(p.0, p.1))
    }

    fn build(bodies: Vec<Vec<Vec<Point>>>, lines: Vec<Vec<Point>>, breaks: &[Vec<Point>], ground: impl Fn(Point) -> f64) -> Self {
        let mut out = Self { banks: Banks::new(&bodies), ..Default::default() };
        for rings in &bodies {
            let mut samples: Vec<_> = rings[0].iter().map(|&p| ground(p)).collect();
            out.areas.push(Body { lake: lower_quartile(&mut samples) - WATER_DROP, channels: Vec::new() });
        }
        // A lake may be cut at a tile seam or duplicated in tile buffers.
        // Match a shared edge, never just two nearby shorelines.
        let mut group: Vec<_> = (0..bodies.len()).collect();
        let mut edges = HashMap::new();
        for (i, rings) in bodies.iter().enumerate() {
            let outer = &rings[0];
            for j in 0..outer.len() {
                let (a, b) = (outer[j], outer[(j + 1) % outer.len()]);
                let key = |p: Point| ((p.0 * 10.).round() as i32, (p.1 * 10.).round() as i32);
                if key(a) == key(b) || separated(a, b, breaks) {
                    continue;
                }
                let edge = (key(a).min(key(b)), key(a).max(key(b)));
                let mid = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
                let neighbour = edges.insert(edge, i).or_else(|| out.banks.area_index(mid));
                if let Some(other) = neighbour.filter(|&o| o != i) {
                    let (mut f, mut t) = (i, other);
                    while group[f] != f {
                        f = group[f];
                    }
                    while group[t] != t {
                        t = group[t];
                    }
                    if f != t {
                        group[f] = t;
                        out.areas[t].lake = out.areas[t].lake.min(out.areas[f].lake);
                    }
                }
            }
        }
        for i in 0..bodies.len() {
            let mut k = i;
            while group[k] != k {
                k = group[k];
            }
            group[i] = k;
            out.areas[i].lake = out.areas[k].lake;
        }
        for line in chains(lines) {
            let points = resample(&line, 15.);
            let mut from = 0;
            for i in 1..points.len() {
                let a = points[i - 1];
                let b = points[i];
                let stop = separated(a, b, breaks);
                if !stop && i + 1 < points.len() {
                    continue;
                }
                let end = if stop { i } else { i + 1 };
                let reach = &points[from..end];
                from = i;
                if reach.len() < 2 {
                    continue;
                }
                let first = out.segments.len();
                let heights = fit(reach, &ground);
                for (pair, h) in reach.windows(2).zip(heights.windows(2)) {
                    let (a, b) = (pair[0], pair[1]);
                    if distance(a, b) < 0.001 {
                        continue;
                    }
                    let index = out.segments.len();
                    out.segments.push(Segment { a, b, start: h[0], end: h[1] });
                    let mid = ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5);
                    for p in [a, mid, b] {
                        if let Some(id) = out.banks.area_index(p) {
                            let ids = &mut out.areas[id].channels;
                            if ids.last() != Some(&index) {
                                ids.push(index);
                            }
                        }
                    }
                    let lo = cell((a.0.min(b.0) - 16., a.1.min(b.1) - 16.));
                    let hi = cell((a.0.max(b.0) + 16., a.1.max(b.1) + 16.));
                    for cx in lo.0..=hi.0 {
                        for cz in lo.1..=hi.1 {
                            out.nearby.entry((cx, cz)).or_default().push(index);
                        }
                    }
                }
                out.reaches.push(first..out.segments.len());
            }
        }
        out
    }

    pub(super) fn reaches(&self) -> impl Iterator<Item = Vec<(Point, f64)>> + '_ {
        self.reaches.iter().map(|range| self.segments[range.clone()].iter().map(|s| (s.a, s.start)).collect())
    }

    fn closest<'a>(&self, ids: impl Iterator<Item = &'a usize>, p: Point) -> Option<(f64, f64)> {
        ids.map(|&i| {
            let s = &self.segments[i];
            let q = nearest_on_segment(p, s.a, s.b);
            let f = distance(q, s.a) / distance(s.a, s.b);
            (distance(q, p), s.start + (s.end - s.start) * f)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    pub(super) fn level_for(&self, area: usize, p: Point) -> Option<f64> {
        let body = self.areas.get(area)?;
        Some(self.closest(body.channels.iter(), p).map_or(body.lake, |(_, y)| y))
    }

    pub(super) fn level_at(&self, p: Point) -> Option<f64> {
        if let Some(id) = self.banks.area_index(p) {
            return self.level_for(id, p);
        }
        self.channel_at(p, 16.)
    }

    pub(super) fn channel_at(&self, p: Point, reach: f64) -> Option<f64> {
        self.closest(self.nearby.get(&cell(p))?.iter(), p).filter(|&(d, _)| d <= reach).map(|(_, y)| y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};
    use crate::world::{parse_way_details, Area, Dem, Waterway, World};
    use std::sync::Arc;

    fn patch(a: f64, b: f64, z: f64) -> Vec<Vec<Point>> {
        vec![vec![(a, z - 12.), (b, z - 12.), (b, z + 12.), (a, z + 12.)]]
    }

    #[test]
    fn reversed_tile_fragments_share_a_monotone_grade_across_a_false_crest() {
        let polygons = vec![patch(0., 240., 0.), patch(240., 600., 0.)];
        let axis = vec![vec![(0., 0.), (240., 0.)], vec![(600., 0.), (240., 0.)]];
        let sample = |(x, _): Point| 110. - x * 0.005 + if (180.0..340.0).contains(&x) { 8. } else { 0. };
        let water = WaterLevels::build(polygons, axis, &[], sample);
        let y = |x| water.level_at((x, 0.)).unwrap();
        assert!(y(0.) - y(600.) > 2.);
        assert!((water.level_for(0, (240., 5.)).unwrap() - water.level_for(1, (240., 5.)).unwrap()).abs() < 1e-6);
        for x in (0..600).step_by(5) {
            let change = y(x as f64) - y(x as f64 + 5.);
            assert!((-1e-5..0.05).contains(&change), "{x}: {change}");
            assert_eq!(y(x as f64), water.level_at((x as f64, 8.)).unwrap());
        }
    }

    #[test]
    fn lake_fragments_stay_level_without_flattening_the_next_pond() {
        let water = WaterLevels::build(vec![patch(0., 240., 0.), patch(240., 400., 0.), patch(0., 400., 30.)], vec![], &[], |(x, z)| if z > 13. { 160. } else { 100. + x * 0.01 });
        assert_eq!(water.level_at((1., 0.)), water.level_at((399., 0.)));
        assert_eq!(water.level_at((240., 30.)), Some(159.5));
        assert!(water.level_at((1., 0.)).unwrap() < 110.);
    }

    #[test]
    fn a_mapped_weir_keeps_two_levels_instead_of_smoothing_through_it() {
        let data =
            parse_way_details(r#"{"elements":[{"type":"node","lat":0,"lon":1,"tags":{"waterway":"weir"}},{"type":"way","tags":{"waterway":"dam"},"geometry":[{"lat":0,"lon":0},{"lat":0,"lon":1}]}]}"#)
                .unwrap();
        assert_eq!(data.infrastructure.len(), 2);
        assert!(data.infrastructure.iter().all(|i| i.kind == InfrastructureKind::HydraulicBreak));
        let pools = WaterLevels::build(vec![patch(0., 300., 0.), patch(300., 600., 0.)], vec![], &[vec![(300., -20.), (300., 20.)]], |(x, _)| if x <= 300. { 110. } else { 100. });
        assert_eq!(pools.level_at((290., 0.)), Some(109.5));
        assert_eq!(pools.level_at((310., 0.)), Some(99.5));
        let water = WaterLevels::build(vec![patch(0., 600., 0.)], vec![vec![(0., 0.), (600., 0.)]], &[vec![(300., -20.), (300., 20.)]], |(x, _)| if x < 300. { 110. } else { 100. });
        assert_eq!(water.level_at((285., 0.)), Some(109.5));
        assert_eq!(water.level_at((315., 0.)), Some(99.5));
    }

    #[test]
    fn river_narrower_than_grid_has_a_wet_bed_across_a_chunk_seam() {
        let raw = [7., 7.02].map(|lon| RawPoint { lat: 45., lon, ele: Some(100.) });
        let route = Arc::new(build_route("river", &raw).unwrap());
        let geo = |(x, z): Point| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let outline = vec![(125., 103.), (325., 103.), (325., 107.), (125., 107.)];
        let mut scene = Scenery::default();
        scene.areas.push(Area { kind: AreaKind::Water, rings: vec![outline.into_iter().map(geo).collect()] });
        scene.waterways.push(Waterway { kind: WaterwayKind::River, line: vec![geo((125., 105.)), geo((325., 105.))] });
        let world = World::with_map_course(route, Some(Dem::default()), 0., Some(&scene), &[], true);
        for cx in [0, 1] {
            let chunk = world.chunk(cx, 0);
            let edge = chunk.water.chunks_exact(3).filter(|p| (p[0] - 240.).abs() < 0.01).collect::<Vec<_>>();
            assert!(!edge.is_empty());
            assert!(edge.iter().all(|p| (p[1] - 99.5).abs() < 0.01));
            let bank = chunk.positions.chunks_exact(3).find(|p| p[0] == 240. && p[2] == 100.).unwrap();
            assert!(bank[1] < 99.5);
        }
    }
}
