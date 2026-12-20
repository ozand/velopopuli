//! Fetches what OpenStreetMap knows about a route's surroundings and caches it,
//! so each route is normally downloaded only once.
//!
//! Scenery — forests, water, roads, bridges and tunnels — comes from OpenStreetMap's own
//! vector tiles, which are fast and dependable. Buildings have two sources, in
//! order of preference:
//! 1. The Overpass API — full detail (mapped heights, storeys, building types),
//!    but served by volunteer-run machines that are often overloaded.
//! 2. The same vector tiles — mostly outlines, sometimes with heights or storeys.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use velopopuli_core::gpx::Route;
use velopopuli_core::world::{overpass_query, parse_overpass, parse_tile, parse_way_details, route_corridor, way_query, Footprint, MapTile, Scenery, WayDetails, MAP_ZOOM, WAY_TAGS};

use crate::now_ms;
use crate::store::Store;

mod overpass;
mod reuse;
mod tiles;
pub use overpass::{clear_shared, overpass_first, save_source, source_view, Source, SourceView};
pub use reuse::reuse_for_import;

const VECTOR_TILES: &str = "https://vector.openstreetmap.org/shortbread_v1";
/// Buildings are fetched this far to either side of the road.
const RADIUS_M: f64 = 350.0;
/// Forests and water are wanted further out: they are what the middle distance is made of.
const SCENERY_RADIUS_M: f64 = 1000.0;
/// Roads are kept out to about the same distance, and footpaths — of which a town has thousands —
/// only where they can be made out. (The test used errs on the generous side, up to double.)
const ROADS_RADIUS_M: f64 = 700.0;
const PATHS_RADIUS_M: f64 = 250.0;
const SPACING_M: f64 = 100.0;
/// Fetch all way details close to the route. The query also fetches tagged carriageways farther out.
const SURFACE_RADIUS_M: f64 = 15.0;
const SURFACE_SPACING_M: f64 = 25.0;
/// Long routes are asked for in stretches, keeping each request small enough for a public server.
const STRETCH_M: f64 = 20_000.0;
/// How long a ride start may wait on each source before giving up on it.
const OVERPASS_BUDGET: Duration = Duration::from_secs(45);
const TILE_BUDGET: Duration = Duration::from_secs(40);
const MAX_TILES: usize = 500;
const MAX_BUILDINGS: usize = 80_000;
/// The map changes slowly; refresh a route's buildings twice a year. Outline-only
/// data is retried sooner, in the hope of getting the detailed version next time.
const MAX_AGE_MS: u64 = 180 * 86_400_000;
const DETAIL_RETRY_MS: u64 = 5 * 60 * 1000;
const FORMAT: u32 = 7;
const SCENERY_FORMAT: u32 = 9;

#[derive(Default, Serialize, Deserialize)]
struct Cached {
    format: u32,
    fetched_at: u64,
    /// All building stretches have data. A later refresh can still be pending.
    detailed: bool,
    #[serde(default)]
    pending: Vec<usize>,
    /// Tile outlines follow Overpass footprints and have unrelated, tile-local IDs.
    #[serde(default)]
    tile_count: usize,
    /// Coordinates already checked for outlines when building detail is incomplete.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outline_tiles: Vec<[u32; 2]>,
    footprints: Vec<Footprint>,
}

impl Cached {
    fn upgrade(mut self) -> Option<Self> {
        if (2..FORMAT).contains(&self.format) {
            if self.format < 4 && !self.detailed {
                self.tile_count = self.footprints.len();
            }
            if self.format < 4 && self.detailed {
                for f in &mut self.footprints {
                    f.legacy_dimension = !f.measured && f.levels.is_none();
                }
            } else {
                for f in &mut self.footprints {
                    if self.format == 2 {
                        f.height = f.estimated_height();
                    } else {
                        f.upgrade_estimate();
                    }
                }
            }
            // Format 6 already tracked coverage and material identity. Keep its
            // progress even while requesting the newly retained building use.
            if self.format < 6 {
                self.fetched_at = 0;
            }
            self.format = FORMAT;
        }
        (self.format == FORMAT && self.tile_count <= self.footprints.len()).then_some(self)
    }

    /// Tile feature numbers are positional, not stable OSM IDs. Replace the
    /// outlines of successful tiles as a group, retaining dimensions by shape.
    fn replace_outlines(&mut self, keys: Vec<[u32; 2]>, mut incoming: Vec<Footprint>) {
        let updated: HashSet<_> = keys.into_iter().collect();
        let base = self.footprints.len() - self.tile_count;
        let mut old = self.footprints.split_off(base);
        let mut previous = Vec::new();
        for f in old.drain(..) {
            // Shortbread IDs pack x and y above the low 20 feature bits (mvt.rs).
            let coord = [(f.id >> 40) as u32, ((f.id >> 20) & 0xfffff) as u32];
            if updated.contains(&coord) {
                previous.push(f);
            } else {
                incoming.push(f);
            }
        }
        merge_tiles(&mut incoming, previous, false);
        merge_tiles(&mut self.footprints, incoming, true);
        self.tile_count = self.footprints.len() - base;
        self.outline_tiles.extend(updated);
        self.outline_tiles.sort_unstable();
        self.outline_tiles.dedup();
    }

    fn refresh(mut self, batch: StretchBatch<Vec<Footprint>>, now: u64) -> Self {
        let old_tiles = self.footprints.split_off(self.footprints.len() - self.tile_count);
        let mut known: HashMap<_, _> = self.footprints.into_iter().map(|f| (f.id, f)).collect();
        let complete = batch.pending.is_empty();
        let mut mapped = Vec::new();
        for mut f in batch.found.into_iter().flatten() {
            if let Some(old) = known.remove(&f.id) {
                retain_dimensions(&mut f, &old);
                if old.legacy_dimension && !f.measured && f.levels.is_none() {
                    // Legacy detailed entries may contain measurements with no provenance.
                    f.height = old.height;
                    f.legacy_dimension = true;
                }
            }
            mapped.push(f);
        }
        if !batch.started_from_scratch || !complete {
            mapped.extend(known.into_values());
        }
        mapped.sort_by_key(|f| f.id);
        mapped.dedup_by_key(|f| f.id);
        mapped.truncate(MAX_BUILDINGS);
        let count = mapped.len();
        merge_tiles(&mut mapped, old_tiles, !complete && !self.detailed);
        if complete {
            self.outline_tiles.clear();
        }
        let detailed = complete || (self.detailed && self.fetched_at != 0);
        Self { format: FORMAT, fetched_at: now, detailed, pending: batch.pending, outline_tiles: self.outline_tiles, tile_count: mapped.len() - count, footprints: mapped }
    }
}

fn retain_dimensions(f: &mut Footprint, other: &Footprint) {
    if !f.measured && (other.measured || (f.levels.is_none() && other.levels.is_some())) {
        f.height = other.height;
        f.measured = other.measured;
    }
    f.levels = f.levels.or(other.levels);
    f.appearance.retain(&other.appearance);
}

// Tile IDs identify a feature's position in a tile, not its OSM way.
// Compare bounding boxes in metres, independent of vertex order and simplification.
fn merge_tiles(mapped: &mut Vec<Footprint>, tiles: Vec<Footprint>, fill: bool) {
    if tiles.is_empty() {
        return;
    }
    let bounds = |f: &Footprint| {
        let mut b = [90., 180., -90., -180.0_f64];
        for &[lat, lon] in &f.ring {
            b = [b[0].min(lat), b[1].min(lon), b[2].max(lat), b[3].max(lon)];
        }
        b
    };
    // Index both corners because a tile boundary may clip one end of a block.
    let cells = |b: [f64; 4]| [0, 2].map(|n| ((b[n] * 10000.).floor() as i32, (b[n + 1] * 1000.).floor() as i32));
    let mut index: HashMap<_, Vec<_>> = HashMap::new();
    for (i, f) in mapped.iter().enumerate() {
        let b = bounds(f);
        for cell in cells(b) {
            index.entry(cell).or_default().push((i, b));
        }
    }
    for tile in tiles {
        let b = bounds(&tile);
        let east = b[0].to_radians().cos();
        let mut best = None;
        let mut distance = f64::INFINITY;
        for (x, y) in cells(b) {
            for i in x - 1..=x + 1 {
                for j in y - 1..=y + 1 {
                    for &(k, a) in index.get(&(i, j)).into_iter().flatten() {
                        let delta = [0, 1, 2, 3].map(|n| (a[n] - b[n]).abs() * 111195. * if n % 2 == 0 { 1. } else { east });
                        let d = delta[0].hypot(delta[1]).max(delta[2].hypot(delta[3]));
                        let area = |r: [f64; 4]| (r[2] - r[0]) * (r[3] - r[1]);
                        let clipped = delta.iter().filter(|&&v| v < 1.).count() == 3 && area(b) >= 0.45 * area(a) && area(b) < area(a);
                        if d < distance && (d < 2. || clipped) {
                            best = Some(k);
                            distance = d;
                        }
                    }
                }
            }
        }
        if let Some(k) = best {
            // The tile may be a parent with the same outline as its upper storeys.
            // Its total height and colour do not describe the individual part.
            if !mapped[k].part {
                retain_dimensions(&mut mapped[k], &tile);
            }
        } else if fill && mapped.len() < MAX_BUILDINGS {
            mapped.push(tile);
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct CachedScenery {
    format: u32,
    fetched_at: u64,
    scenery: Scenery,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refresh: Option<tiles::Refresh>,
    /// When road tags were last asked for, so a down Overpass doesn't delay every ride.
    #[serde(default)]
    surfaces_tried_at: u64,
    #[serde(default)]
    surfaces_tried_version: u32,
    #[serde(default)]
    surfaces_pending: Vec<usize>,
}

/// Completed queries are distinct from height metadata. Even a complete
/// reply may contain only outlines, or no buildings at all.
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapCoverage {
    tiles: Option<usize>,
    tiles_planned: Option<usize>,
    stale: bool,
    planned: usize,
    buildings: Option<usize>,
    ways: Option<usize>,
    tagged: usize,
    footprints: usize,
}

impl MapCoverage {
    fn new(planned: usize, buildings: Option<&Cached>, scenery: Option<&CachedScenery>) -> Self {
        let completed = |complete: bool, pending: &[usize]| {
            if complete {
                planned
            } else if pending.is_empty() {
                0
            } else {
                planned.saturating_sub(pending.len())
            }
        };
        let footprints = buildings.map_or(&[][..], |b| b.footprints.as_slice());
        Self {
            tiles: None,
            tiles_planned: None,
            stale: buildings.is_some_and(|b| b.detailed && !b.pending.is_empty()) || scenery.is_some_and(|s| s.refresh.is_some() || (!s.surfaces_pending.is_empty() && s.scenery.way_tags != 0)),
            planned,
            buildings: buildings.map(|b| completed(b.detailed && b.fetched_at != 0, &b.pending)),
            ways: scenery.map(|s| completed(s.scenery.way_tags == WAY_TAGS, if s.surfaces_tried_version == WAY_TAGS { &s.surfaces_pending } else { &[] })),
            tagged: footprints.iter().filter(|b| b.measured || b.levels.is_some()).count(),
            footprints: footprints.len(),
        }
    }
}

/// What the map holds for a route. Either part is empty if it wasn't wanted or couldn't be had.
#[derive(Default)]
pub struct MapData {
    pub footprints: Vec<Footprint>,
    pub scenery: Option<Scenery>,
    pub coverage: MapCoverage,
}

struct StretchBatch<T> {
    found: Vec<T>,
    pending: Vec<usize>,
    started_from_scratch: bool,
}

impl<T> StretchBatch<T> {
    fn new(n: usize, step: usize, pending: &[usize]) -> Self {
        let started_from_scratch = pending.is_empty() || pending.iter().any(|&i| i >= n || i % step != 0);
        let pending = if started_from_scratch { (0..n).step_by(step).collect() } else { pending.to_vec() };
        Self { found: Vec::new(), pending, started_from_scratch }
    }

    fn accept(&mut self, data: T) {
        self.found.push(data);
        self.pending.remove(0);
    }

    // Only subdivide on a later load. Preserve the 20 km coverage unit and
    // avoid immediately resubmitting work after a throttle or timeout.
    fn pieces(&self, n: usize, step: usize) -> impl Iterator<Item = (usize, usize)> {
        let start = self.pending[0];
        let end = (start + step).min(n);
        let size = if self.started_from_scratch { step } else { step.div_ceil(4) };
        (start..end).step_by(size).map(move |a| (a, (a + size).min(end)))
    }
}

async fn fetch_stretches<T>(layer: &str, store: &Store, (n, step): (usize, usize), pending: &[usize], query: impl Fn(usize, usize) -> String, parse: fn(&str) -> Result<T, String>) -> StretchBatch<T> {
    let mut batch = StretchBatch::new(n, step, pending);
    if std::env::var_os("VP_SKIP_OVERPASS").is_some() || batch.pending.is_empty() {
        return batch;
    }
    // Try all shared hits first, even if a missing stretch would stall the network.
    let mut missing = Vec::new();
    for &from in &batch.pending {
        let text = query(from, (from + step).min(n));
        if let Some(data) = overpass::cached(store, &text, parse) {
            batch.found.push(data);
        } else {
            missing.push(from);
        }
    }
    batch.pending = missing;
    if batch.pending.is_empty() {
        return batch;
    }
    let (Ok(mut providers), Ok(http)) = (overpass::Providers::configured(store), overpass::http()) else {
        crate::diag::event("map", "Overpass source unavailable. Check the map settings.");
        return batch;
    };
    // Keep progress outside the timed future so cancellation cannot discard good replies.
    let requests = async {
        while let Some(&from) = batch.pending.first() {
            let end = (from + step).min(n);
            for (a, b) in batch.pieces(n, step) {
                let text = query(a, b);
                let cached = if (a, b) == (from, end) { None } else { overpass::cached(store, &text, parse) };
                let data = if let Some(hit) = cached {
                    hit
                } else {
                    let Ok((data, body)) = providers.request(http, &text, parse).await else { return };
                    overpass::remember(store, text, body);
                    data
                };
                if b == end {
                    batch.accept(data);
                } else {
                    batch.found.push(data);
                }
            }
        }
    };
    let expired = tokio::time::timeout(OVERPASS_BUDGET, requests).await.is_err();
    crate::diag::event("map", format!("Overpass {layer}: {} pending, deadline reached: {expired}", batch.pending.len()));
    // A consistently failing stretch must not starve the rest of the route.
    if !batch.pending.is_empty() {
        batch.pending.rotate_left(1);
    }
    batch
}

fn fresh<T>(cached: &Option<T>, fetched_at: impl Fn(&T) -> u64, max_age: impl Fn(&T) -> u64) -> bool {
    cached.as_ref().is_some_and(|c| now_ms().saturating_sub(fetched_at(c)) < max_age(c))
}

fn road_tags_stale(cached: &CachedScenery, now: u64) -> bool {
    let due = cached.scenery.way_tags != WAY_TAGS || !cached.surfaces_pending.is_empty() || now.saturating_sub(cached.surfaces_tried_at) >= MAX_AGE_MS;
    let can_retry = cached.surfaces_tried_version != WAY_TAGS || now.saturating_sub(cached.surfaces_tried_at) >= DETAIL_RETRY_MS;
    due && can_retry
}

fn scenery_with_cached_details(old: Scenery) -> Scenery {
    Scenery {
        paving: old.paving,
        objects: old.objects,
        ways: old.ways,
        boundaries: old.boundaries,
        utilities: old.utilities,
        infrastructure: old.infrastructure,
        mapped_fords: old.mapped_fords,
        way_tags: old.way_tags,
        ..Scenery::default()
    }
}

impl CachedScenery {
    fn accept_ways(&mut self, batch: StretchBatch<WayDetails>, now: u64) {
        self.surfaces_tried_at = now;
        self.surfaces_tried_version = WAY_TAGS;
        self.surfaces_pending = batch.pending;
        let s = &mut self.scenery;
        let complete = self.surfaces_pending.is_empty();
        if complete {
            s.way_tags = WAY_TAGS;
        }
        if batch.found.is_empty() {
            return;
        }
        // Prefer fresh tags where stretches overlap. Keep older data in
        // unanswered areas and when only the vector tile service succeeds.
        let mut merged = WayDetails::default();
        for part in batch.found {
            merged.roads.extend(part.roads);
            merged.boundaries.extend(part.boundaries);
            merged.replaced_boundaries.extend(part.replaced_boundaries);
            merged.utilities.extend(part.utilities);
            merged.infrastructure.extend(part.infrastructure);
            merged.paving.extend(part.paving);
            merged.fords.extend(part.fords);
            merged.objects.extend(part.objects);
        }
        if !batch.started_from_scratch || !complete {
            merged.roads.append(&mut s.ways);
            merged.boundaries.append(&mut s.boundaries);
            merged.utilities.append(&mut s.utilities);
            merged.infrastructure.append(&mut s.infrastructure);
            merged.paving.append(&mut s.paving);
            merged.fords.append(&mut s.mapped_fords);
            merged.objects.append(&mut s.objects);
        }
        let line_key = |points: &[[f64; 2]]| points.iter().map(|p| p.map(f64::to_bits)).collect::<Vec<_>>();
        let mut ids = HashSet::new();
        let mut lines = HashSet::new();
        merged.roads.retain(|way| {
            let unique_line = lines.insert(line_key(&way.line));
            way.osm_id.map_or(unique_line, |id| ids.insert(id))
        });
        lines.clear();
        // Otherwise stale uncut geometry from a neighbouring stretch would close the entrance.
        lines.extend(merged.replaced_boundaries.iter().map(|line| line_key(line)));
        merged.boundaries.retain(|b| lines.insert(line_key(&b.line)));
        let mut objects = HashSet::new();
        merged.objects.retain(|o| objects.insert(o.key()));
        let mut infrastructure = HashSet::new();
        merged.infrastructure.retain(|i| infrastructure.insert((i.kind as u8, i.layer, line_key(&i.line))));
        let mut fords = HashSet::new();
        merged.fords.retain(|f| fords.insert(f.map(f64::to_bits)));
        s.ways = merged.roads;
        s.boundaries = merged.boundaries;
        let mut utilities = HashSet::new();
        merged.utilities.retain(|f| utilities.insert(f.key()));
        s.utilities = merged.utilities;
        s.infrastructure = merged.infrastructure;
        let mut paving = HashSet::new();
        merged.paving.retain(|p| paving.insert(p.key()));
        s.paving = merged.paving;
        s.mapped_fords = merged.fords;
        s.objects = merged.objects;
    }
}

/// Buildings and scenery for a route: from the cache where present and fresh, otherwise
/// downloaded. Never fails — offline simply means none (or older ones).
pub async fn load(http: &reqwest::Client, store: &Store, route_id: &str, route: &Route, want_buildings: bool, want_scenery: bool) -> MapData {
    let (buildings_name, scenery_name) = (format!("buildings-{route_id}"), format!("scenery-{route_id}"));
    let cached = if want_buildings { store.get::<Cached>(&buildings_name) } else { None };
    let needs_use = cached.as_ref().is_some_and(|c| c.format == 6);
    let cached = cached.and_then(Cached::upgrade);
    let cached_scenery: Option<CachedScenery> = if want_scenery { store.get(&scenery_name).filter(|c: &CachedScenery| matches!(c.format, 4..=SCENERY_FORMAT)) } else { None };
    let need_buildings = want_buildings
        && !(cached.is_some() && std::env::var_os("VP_SKIP_OVERPASS").is_some())
        && (needs_use || !fresh(&cached, |c| c.fetched_at, |c| if c.detailed && c.pending.is_empty() { MAX_AGE_MS } else { DETAIL_RETRY_MS }));
    let mut scene = cached_scenery.unwrap_or_default();
    let tile_plan = if want_scenery { tiles::plan(route, SCENERY_RADIUS_M) } else { vec![] };
    let requested = if want_scenery { scene.requests(&tile_plan, now_ms()) } else { vec![] };
    // Road tags come from Overpass, which is often down: asked again on later rides until it answers.
    let need_surfaces = want_scenery && std::env::var_os("VP_SKIP_OVERPASS").is_none() && road_tags_stale(&scene, now_ms());
    let step = ((STRETCH_M / route.step) as usize).max(1);
    let planned = route.n.div_ceil(step);
    let building_pending = cached.as_ref().map_or(&[][..], |c| c.pending.as_slice());
    let way_pending = if scene.surfaces_tried_version == WAY_TAGS { scene.surfaces_pending.as_slice() } else { &[] };

    // Buildings, vector tiles and road detail are independent requests. Each query uses one provider at a time.
    let (overpass, tiles, surfaces) = tokio::join!(
        async {
            if need_buildings {
                Some(fetch_stretches("buildings", store, (route.n, step), building_pending, |a, b| overpass_query(route, a, b, RADIUS_M, SPACING_M), parse_overpass).await)
            } else {
                None
            }
        },
        tiles::fetch(http, &requested),
        async {
            if need_surfaces {
                Some(fetch_stretches("ways", store, (route.n, step), way_pending, |a, b| way_query(route, a, b, SURFACE_RADIUS_M, SURFACE_SPACING_M), parse_way_details).await)
            } else {
                None
            }
        }
    );

    let mut changed = !tiles.is_empty();
    let mut known_tiles: Vec<_> = tiles.iter().map(|((x, y), _)| [*x, *y]).collect();
    let mut tile_buildings = scene.accept_tiles(route, &tile_plan, tiles);
    if let Some(batch) = surfaces {
        scene.accept_ways(batch, now_ms());
        // A usable way reply can outlive a tile outage. A zero timestamp keeps
        // the tile layer eligible for download on the next ride.
        if scene.format == 0 {
            scene.format = SCENERY_FORMAT;
        }
        changed = true;
    }
    if changed {
        if let Err(e) = store.set(&scenery_name, &scene) {
            crate::diag::event("map", format!("caching scenery failed: {e}"));
        }
    }
    let mut buildings = cached.unwrap_or_default();
    // A tile retry can restore missing outlines even while the detail service
    // is cooling down. Never immediately request a failed scenery tile again.
    let need_outlines = want_buildings && !buildings.detailed && overpass.as_ref().is_none_or(|batch| !batch.pending.is_empty());
    if need_outlines && requested.is_empty() && (buildings.tile_count == 0 || !buildings.outline_tiles.is_empty()) {
        let plan = tiles::plan(route, RADIUS_M);
        let missing = tiles::missing(&plan, &buildings.outline_tiles);
        for ((x, y), mut tile) in tiles::fetch(http, &missing).await {
            known_tiles.push([x, y]);
            tile_buildings.append(&mut tile.footprints);
        }
    }
    let add_outlines = need_outlines && !known_tiles.is_empty();
    if overpass.is_some() || add_outlines {
        let near = route_corridor(route, RADIUS_M);
        tile_buildings.retain(|f| f.ring.first().is_some_and(|p| near(p[0], p[1])));
        if add_outlines {
            buildings.replace_outlines(known_tiles, std::mem::take(&mut tile_buildings));
        }
        if let Some(batch) = overpass {
            buildings = buildings.refresh(batch, now_ms());
        }
        // A complete Overpass reply may lack dimensions that a tile carries.
        merge_tiles(&mut buildings.footprints, tile_buildings, false);
        if let Err(e) = store.set(&buildings_name, &buildings) {
            crate::diag::event("map", format!("caching buildings failed: {e}"));
        }
    }
    let mut coverage = MapCoverage::new(planned, want_buildings.then_some(&buildings), want_scenery.then_some(&scene));
    if std::env::var_os("VP_SKIP_OVERPASS").is_some() {
        coverage.ways = None;
        coverage.buildings = None;
        coverage.stale = scene.refresh.is_some();
    }
    if want_scenery {
        coverage.tiles_planned = Some(tile_plan.len());
        coverage.tiles = Some(tile_plan.len() - tiles::missing(&tile_plan, &scene.scenery.tiles).len());
    }
    let scenery = (want_scenery
        && (scene.fetched_at != 0
            || !scene.scenery.tiles.is_empty()
            || !scene.scenery.ways.is_empty()
            || !scene.scenery.objects.is_empty()
            || !scene.scenery.utilities.is_empty()
            || !scene.scenery.infrastructure.is_empty()
            || !scene.scenery.boundaries.is_empty()
            || !scene.scenery.mapped_fords.is_empty()))
    .then_some(scene.scenery);
    MapData { footprints: buildings.footprints, scenery, coverage }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_retries_split_only_the_pending_stretch_and_clip_the_tail() {
        let mut batch = StretchBatch::new(37, 20, &[]);
        assert_eq!(batch.pieces(37, 20).collect::<Vec<_>>(), [(0, 20)]);
        batch.accept(1);
        let retry = StretchBatch::<u8>::new(37, 20, &batch.pending);
        assert_eq!(retry.pieces(37, 20).collect::<Vec<_>>(), [(20, 25), (25, 30), (30, 35), (35, 37)]);
    }

    fn house(id: u64, lon: f64, height: f32, levels: Option<u16>, measured: bool) -> Footprint {
        Footprint { id, height, levels, measured, ring: vec![[45., lon], [45.0002, lon], [45.0002, lon + 0.00015], [45., lon + 0.00015], [45., lon]], ..Default::default() }
    }

    #[test]
    fn refreshing_outlines_uses_tile_coverage_instead_of_feature_order() {
        let mut cache = Cached::default();
        let key = |x: u64, n: u64| (x << 40) | (1 << 20) | n;
        cache.replace_outlines(vec![[1, 1], [2, 1]], vec![house(key(1, 1), 7., 22., Some(7), true), house(key(2, 1), 7.01, 4., None, false)]);
        cache.replace_outlines(vec![[1, 1]], vec![house(key(1, 1), 7.03, 7., None, false), house(key(1, 2), 7., 7., None, false)]);
        assert_eq!(cache.tile_count, 3);
        assert_eq!(cache.footprints.iter().find(|f| f.id == key(1, 2)).unwrap().height, 22.);
        assert_eq!(cache.footprints.iter().find(|f| f.id == key(1, 1)).unwrap().height, 7.);
        assert!(cache.footprints.iter().any(|f| f.id == key(2, 1)));
        assert_eq!(cache.outline_tiles, [[1, 1], [2, 1]]);
    }

    #[test]
    fn partial_building_cache_recovers_only_missing_stretches() {
        let first = house(1, 7., 12., Some(2), true);
        let mut batch = StretchBatch::new(30, 10, &[]);
        batch.accept(vec![first.clone()]);
        // The second request failed. The tile has a different ID and quantised coordinates.
        let tiles = vec![house(500, 7.000005, 7., None, false), house(501, 7.001, 4., None, false), house(502, 7.002, 18., Some(5), true)];
        let mut partial = Cached::default();
        partial.replace_outlines(vec![[0, 0]], tiles);
        let partial = partial.refresh(batch, 100);
        assert_eq!(partial.pending, [10, 20]);
        assert_eq!(partial.tile_count, 2);
        assert_eq!(partial.footprints[0], first);
        let bytes = serde_json::to_vec(&partial).unwrap();
        let partial = serde_json::from_slice::<Cached>(&bytes).unwrap().upgrade().unwrap();
        let failed = StretchBatch::new(30, 10, &partial.pending);
        let offline = partial.refresh(failed, 200);
        assert_eq!(offline.footprints.len(), 3);
        assert_eq!(offline.footprints[0], first);
        let mut retry = StretchBatch::new(30, 10, &offline.pending);
        assert_eq!(retry.pending, [10, 20]);
        retry.accept(vec![house(1, 7., 4., None, false), house(2, 7.001, 49., Some(16), false)]);
        retry.accept(vec![house(3, 7.002, 7., None, false)]);
        let full = offline.refresh(retry, 300);
        assert!(full.detailed);
        assert_eq!(full.footprints.len(), 3);
        assert_eq!(full.footprints[0], first);
        assert_eq!(full.footprints[1].levels, Some(16));
        assert_eq!(full.footprints[2], house(3, 7.002, 18., Some(5), true));
    }

    #[test]
    fn clipped_tile_outline_does_not_duplicate_a_block_or_hide_its_neighbour() {
        let mut mapped = vec![house(1, 7., 12., Some(2), true)];
        let mut clipped = house(42, 7., 7., None, false);
        for p in &mut clipped.ring {
            p[0] = p[0].max(45.00008);
        }
        merge_tiles(&mut mapped, vec![clipped, house(43, 7.0002, 7., None, false)], true);
        assert_eq!(mapped.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 43]);
    }

    #[test]
    fn measured_height_and_storeys_survive_separate_refreshes() {
        let mut current = house(2, 7., 12., None, true);
        retain_dimensions(&mut current, &house(2, 7., 7., Some(2), false));
        assert_eq!(current, house(2, 7., 12., Some(2), true));
        let mut updated = house(2, 7., 10., Some(3), false);
        retain_dimensions(&mut updated, &current);
        assert_eq!(updated, house(2, 7., 12., Some(3), true));
    }

    #[test]
    fn legacy_building_json_can_be_used_offline_and_requests_new_tags() {
        let legacy = r#"{"format":3,"fetched_at":900,"detailed":true,"footprints":[{"id":2,"height":18.5,"ring":[]}]}"#;
        let old = serde_json::from_str::<Cached>(legacy).unwrap().upgrade().unwrap();
        assert_eq!(old.fetched_at, 0);
        assert_eq!(old.footprints[0].height, 18.5);
        assert_eq!(old.footprints[0].levels, None);
        let failed = old.refresh(StretchBatch::new(1, 1, &[]), 100);
        let old = serde_json::from_slice::<Cached>(&serde_json::to_vec(&failed).unwrap()).unwrap().upgrade().unwrap();
        let mut batch = StretchBatch::new(1, 1, &[]);
        batch.accept(vec![house(2, 7., 7., None, false)]);
        assert_eq!(old.refresh(batch, 200).footprints[0].height, 18.5);
    }

    #[test]
    fn old_outline_cache_is_regraded_without_overwriting_measured_height() {
        let entry = |format, detailed| Cached {
            format,
            detailed,
            fetched_at: 4,
            pending: vec![],
            tile_count: 0,
            outline_tiles: vec![],
            footprints: vec![Footprint { id: 1, levels: None, measured: false, height: 18.5, ring: vec![[0., 0.], [0.001, 0.], [0.001, 0.00015], [0., 0.00015], [0., 0.]], ..Default::default() }],
        };
        let old = entry(2, false).upgrade().unwrap();
        assert_eq!(old.format, FORMAT);
        assert_eq!(old.footprints[0].height, old.footprints[0].estimated_height());
        assert_eq!(entry(2, true).upgrade().unwrap().footprints[0].height, 18.5);
        assert_eq!(entry(FORMAT, false).upgrade().unwrap().footprints[0].height, 18.5);
    }

    #[test]
    fn v6_regrades_offline_without_losing_coverage_or_reinstating_stale_guesses() {
        let block = house(1, 7., 37., None, false);
        let mut part = house(2, 7.001, 16., Some(5), true);
        part.part = true;
        part.min_height = 3.;
        part.min_level = 1;
        let home = house(3, 7.002, 7., Some(2), false);
        let v6 = Cached { format: 6, fetched_at: 123, detailed: true, footprints: vec![block, part.clone(), home.clone()], ..Default::default() };
        let old = v6.upgrade().unwrap();
        assert_eq!(MapCoverage::new(1, Some(&old), None).buildings, Some(1));
        assert!(old.footprints[0].height < 13.);
        assert_eq!(old.footprints[1..], [part.clone(), home.clone()]);
        let failed = old.refresh(StretchBatch::new(1, 1, &[]), 300);
        assert_eq!(MapCoverage::new(1, Some(&failed), None).buildings, Some(1));
        assert_eq!(failed.pending, [0]);
        let old = serde_json::from_slice::<Cached>(&serde_json::to_vec(&failed).unwrap()).unwrap().upgrade().unwrap();
        let mut batch = StretchBatch::new(1, 1, &old.pending);
        batch.accept(vec![house(1, 7., 6.5, None, false)]);
        let refreshed = old.refresh(batch, 400);
        assert_eq!(refreshed.footprints[0].height, 6.5);
        assert_eq!(refreshed.footprints[1..], [part, home]);
        assert!(refreshed.pending.is_empty());
    }

    #[test]
    fn legacy_partial_cache_keeps_missing_offsets_and_tile_sources() {
        let v6 = Cached { format: 6, fetched_at: 123, pending: vec![20, 10], tile_count: 1, footprints: vec![house(1, 7., 12., None, true), house(2, 7.001, 31., None, false)], ..Default::default() };
        let old = v6.upgrade().unwrap();
        assert_eq!(old.pending, [20, 10]);
        assert_eq!(old.tile_count, 1);
        assert_eq!(old.footprints[0].height, 12.);
        assert!(old.footprints[1].height < 13.);
        assert_eq!(MapCoverage::new(3, Some(&old), None).buildings, Some(1));
    }

    #[test]
    fn v5_finish_is_preserved_offline_until_material_identity_is_refreshed() {
        let legacy = r#"{"format":5,"fetched_at":900,"detailed":true,"footprints":[{"id":2,"height":18.5,"ring":[],"appearance":{"wall":[200,100,10],"wall_material":[173,94,67]}}]}"#;
        let old = serde_json::from_str::<Cached>(legacy).unwrap().upgrade().unwrap();
        assert_eq!((old.format, old.fetched_at), (FORMAT, 0));
        let old_style = serde_json::to_value(old.footprints[0].appearance).unwrap();
        assert_eq!(old_style["wall"], serde_json::json!([200, 100, 10]));
        assert!(old_style.get("facade").is_none());
        let mut batch = StretchBatch::new(10, 10, &old.pending);
        batch.accept(parse_overpass(r#"{"elements":[{"id":2,"tags":{"building":"house","building:material":"brick"},"geometry":[{"lat":45,"lon":7},{"lat":45.0002,"lon":7},{"lat":45.0002,"lon":7.00015},{"lat":45,"lon":7}]}]}"#).unwrap());
        let new = old.refresh(batch, 1000);
        let style = serde_json::to_value(new.footprints[0].appearance).unwrap();
        assert_eq!(style["facade"], "brick");
        assert_eq!(style["wall"], old_style["wall"]);
    }

    #[test]
    fn v4_keeps_old_dimensions_offline_and_refreshes_new_building_metadata() {
        let v4 = Cached { format: 4, fetched_at: 100, detailed: true, footprints: vec![house(1, 7., 12., Some(2), true)], ..Default::default() };
        let old = v4.upgrade().unwrap();
        assert_eq!(old.format, FORMAT);
        assert_eq!(old.fetched_at, 0);
        assert_eq!(MapCoverage::new(1, Some(&old), None).buildings, Some(0));
        let mut batch = StretchBatch::new(10, 10, &old.pending);
        batch.accept(parse_overpass(r#"{"elements":[{"id":1,"tags":{"building":"house","building:colour":"red"},"geometry":[{"lat":45,"lon":7},{"lat":45.0002,"lon":7},{"lat":45.0002,"lon":7.00015},{"lat":45,"lon":7}]}]}"#).unwrap());
        let new = old.refresh(batch, 200);
        let f = &new.footprints[0];
        assert!(!f.appearance.is_empty());
        assert_eq!((f.height, f.levels, f.measured), (12., Some(2), true));
        let mut missing = house(1, 7., 7., None, false);
        retain_dimensions(&mut missing, f);
        assert_eq!(missing.appearance, f.appearance);
        assert_eq!(MapCoverage::new(1, Some(&new), None).buildings, Some(1));
    }

    #[test]
    fn coverage_separates_completed_queries_from_tag_availability() {
        let mut buildings = Cached { pending: vec![10, 20], footprints: vec![house(42, 7., 10., None, false), house(43, 7.001, 12., Some(2), true)], ..Default::default() };
        let coverage = MapCoverage::new(3, Some(&buildings), None);
        assert_eq!((coverage.buildings, coverage.ways, coverage.tagged, coverage.footprints), (Some(1), None, 1, 2));
        buildings.pending.clear();
        buildings.detailed = true;
        buildings.fetched_at = 100;
        let coverage = MapCoverage::new(3, Some(&buildings), Some(&CachedScenery::default()));
        assert_eq!((coverage.buildings, coverage.ways, coverage.tagged, coverage.footprints), (Some(3), Some(0), 1, 2));
    }

    #[test]
    fn partial_gate_refresh_replaces_the_old_continuous_fence() {
        let line = r#"{"type":"way","nodes":[1,2,3],"tags":{"barrier":"fence"},"geometry":[{"lat":0,"lon":0},{"lat":0,"lon":0.001},{"lat":0,"lon":0.002}]}"#;
        let gate = r#"{"type":"node","id":2,"lat":0,"lon":0.001,"tags":{"barrier":"gate"}}"#;
        let mut cache = CachedScenery::default();
        cache.scenery.boundaries = parse_way_details(&format!(r#"{{"elements":[{line}]}}"#)).unwrap().boundaries;
        let mut batch = StretchBatch::new(2, 1, &[]);
        batch.accept(parse_way_details(&format!(r#"{{"elements":[{line},{gate}]}}"#)).unwrap());
        cache.accept_ways(batch, 100);
        assert_eq!(cache.scenery.boundaries.len(), 2);
        assert!(cache.scenery.boundaries.iter().all(|b| b.line.len() == 2));
    }

    #[test]
    fn way_batches_survive_offline_load_and_deduplicate_overlapping_stretches() {
        let response = || {
            parse_way_details(
                r#"{"elements":[
           {"type":"way","id":9,"tags":{"highway":"residential"},"geometry":[{"lat":45,"lon":7},{"lat":45.001,"lon":7}]},
           {"type":"node","id":21,"lat":45.0,"lon":7.0,"tags":{"natural":"tree"}},
           {"type":"node","id":22,"lat":45.0,"lon":7.0,"tags":{"highway":"street_lamp"}}
        ]}"#,
            )
            .unwrap()
        };
        let mut cache = CachedScenery::default();
        let mut batch = StretchBatch::new(25, 10, &[]);
        batch.accept(response());
        cache.accept_ways(batch, 100);
        assert_eq!(cache.surfaces_pending, [10, 20]);
        assert!(!road_tags_stale(&cache, 101));
        assert!(road_tags_stale(&cache, 100 + DETAIL_RETRY_MS));
        let mut cache: CachedScenery = serde_json::from_slice(&serde_json::to_vec(&cache).unwrap()).unwrap();
        let offline = StretchBatch::new(25, 10, &cache.surfaces_pending);
        cache.accept_ways(offline, 200);
        assert_eq!(cache.scenery.ways.len(), 1);
        assert_eq!(cache.scenery.objects.len(), 2);
        assert_eq!(MapCoverage::new(3, None, Some(&cache)).ways, Some(1));
        let mut retry = StretchBatch::new(25, 10, &cache.surfaces_pending);
        assert_eq!(retry.pending, [10, 20]);
        retry.accept(response());
        retry.accept(WayDetails::default());
        cache.accept_ways(retry, 300);
        assert_eq!(cache.scenery.ways.len(), 1);
        assert_eq!(cache.scenery.objects.len(), 2);
        assert_eq!(cache.scenery.way_tags, WAY_TAGS);
        assert_eq!(MapCoverage::new(3, None, Some(&cache)).ways, Some(3));
        assert!(!road_tags_stale(&cache, 300 + DETAIL_RETRY_MS));
    }

    #[test]
    fn road_tag_schema_upgrade_retries_once_before_cooldown() {
        let now = MAX_AGE_MS * 2;
        let mut cached = CachedScenery {
            refresh: None,
            surfaces_pending: vec![],
            format: 5,
            fetched_at: now,
            surfaces_tried_at: now - 1,
            surfaces_tried_version: WAY_TAGS - 1,
            scenery: Scenery { way_tags: WAY_TAGS - 1, ..Default::default() },
        };
        assert!(road_tags_stale(&cached, now));
        cached.surfaces_tried_version = WAY_TAGS;
        assert!(!road_tags_stale(&cached, now));
        assert!(road_tags_stale(&cached, now + DETAIL_RETRY_MS));
        cached.scenery.way_tags = WAY_TAGS;
        assert!(!road_tags_stale(&cached, now));
    }

    #[test]
    fn tile_refresh_keeps_previously_mapped_fords() {
        let ford = [45.0, 7.0];
        let wall = velopopuli_core::world::Infrastructure { kind: velopopuli_core::world::InfrastructureKind::RetainingWall, layer: 0, line: vec![[45., 7.], [45.001, 7.]] };
        let cached = CachedScenery {
            refresh: None,
            surfaces_pending: vec![],
            format: SCENERY_FORMAT,
            fetched_at: 0,
            surfaces_tried_at: 0,
            surfaces_tried_version: 0,
            scenery: Scenery { infrastructure: vec![wall.clone()], mapped_fords: vec![ford], way_tags: WAY_TAGS, tiles: vec![[1, 2]], ..Default::default() },
        };
        let refreshed = scenery_with_cached_details(cached.scenery);
        assert_eq!(refreshed.mapped_fords, vec![ford]);
        assert_eq!(refreshed.infrastructure, vec![wall]);
        assert_eq!(refreshed.way_tags, WAY_TAGS);
        assert!(refreshed.tiles.is_empty());
    }
}
