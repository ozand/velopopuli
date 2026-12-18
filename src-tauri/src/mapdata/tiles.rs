//! A tile is complete only after decoding. Keep a usable older map visible
//! while gathering its replacement across one or more bounded loads.
use super::{now_ms, CachedScenery, MapTile, Route, Scenery, MAP_ZOOM, MAX_AGE_MS, MAX_TILES, PATHS_RADIUS_M, RADIUS_M, ROADS_RADIUS_M, SCENERY_FORMAT, TILE_BUDGET, VECTOR_TILES};
use futures::stream::{self, StreamExt};
use std::collections::HashSet;
use std::time::Duration;
use velopopuli_core::world::{corridor_tiles, route_corridor, Footprint};

type Coord = (u32, u32);
type Tile = (Coord, MapTile);

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Refresh {
    started_at: u64,
    format: u32,
    map: Scenery,
}

pub(super) fn plan(route: &Route, radius: f64) -> Vec<Coord> {
    let mut keys = corridor_tiles(route, radius);
    if keys.len() > MAX_TILES && radius > RADIUS_M {
        keys = corridor_tiles(route, RADIUS_M);
    }
    keys
}

pub(super) fn missing(keys: &[Coord], have: &[[u32; 2]]) -> Vec<Coord> {
    let seen: HashSet<_> = have.iter().copied().collect();
    keys.iter().copied().filter(|&(x, y)| !seen.contains(&[x, y])).collect()
}

async fn collect(stream: impl futures::Stream<Item = Option<Tile>>, budget: Duration) -> Vec<Tile> {
    let mut ready = Vec::new();
    let _ = tokio::time::timeout(budget, async {
        futures::pin_mut!(stream);
        while let Some(tile) = stream.next().await {
            if let Some(tile) = tile {
                ready.push(tile);
            }
        }
    })
    .await;
    ready.sort_by_key(|t| t.0);
    ready
}

pub(super) async fn fetch(http: &reqwest::Client, keys: &[Coord]) -> Vec<Tile> {
    if keys.is_empty() {
        return vec![];
    }
    if keys.len() > MAX_TILES {
        crate::diag::event("map", format!("tile limit exceeded: {}", keys.len()));
        return vec![];
    }
    // A repeatable single-tile failure for the automated desktop smoke run.
    #[cfg(debug_assertions)]
    let drop_tile = std::env::var_os("VP_SMOKE").and_then(|_| std::env::var("VP_SMOKE_DROP_TILE").ok());
    let requests = stream::iter(keys.iter().copied())
        .map(|(x, y)| {
            #[cfg(debug_assertions)]
            let omit = drop_tile.as_ref().is_some_and(|s| s == &format!("{x},{y}"));
            async move {
                #[cfg(debug_assertions)]
                if omit {
                    crate::diag::event("map", format!("smoke: omitted {x},{y}"));
                    return None;
                }
                let res = http.get(format!("{VECTOR_TILES}/{MAP_ZOOM}/{x}/{y}.mvt")).send().await.ok()?;
                // Shortbread can return no tile over open water.
                let tile = match res.status() {
                    reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::NO_CONTENT => MapTile::default(),
                    reqwest::StatusCode::OK => super::parse_tile(&res.bytes().await.ok()?, MAP_ZOOM, x, y)?,
                    _ => return None,
                };
                Some(((x, y), tile))
            }
        })
        .buffer_unordered(8);
    let ready = collect(requests, TILE_BUDGET).await;
    crate::diag::event("map", format!("vector tiles: requested {}, decoded {}, pending {}", keys.len(), ready.len(), keys.len() - ready.len()));
    ready
}

impl CachedScenery {
    pub(super) fn refreshing(&self, now: u64) -> bool {
        !self.scenery.tiles.is_empty() && (self.format != SCENERY_FORMAT || now.saturating_sub(self.fetched_at) >= MAX_AGE_MS)
    }

    pub(super) fn requests(&mut self, keys: &[Coord], now: u64) -> Vec<Coord> {
        if !self.refreshing(now) {
            self.refresh = None;
            return missing(keys, &self.scenery.tiles);
        }
        let stage = self.refresh.get_or_insert_with(|| Refresh { started_at: now, format: SCENERY_FORMAT, map: Scenery::default() });
        if stage.format != SCENERY_FORMAT || now.saturating_sub(stage.started_at) >= MAX_AGE_MS {
            *stage = Refresh { started_at: now, format: SCENERY_FORMAT, map: Scenery::default() };
        }
        missing(keys, &stage.map.tiles)
    }

    pub(super) fn accept_tiles(&mut self, route: &Route, keys: &[Coord], tiles: Vec<Tile>) -> Vec<Footprint> {
        let mut footprints = Vec::new();
        if tiles.is_empty() {
            return footprints;
        }
        let near_roads = route_corridor(route, ROADS_RADIUS_M);
        let near_paths = route_corridor(route, PATHS_RADIUS_M);
        let mut seen: HashSet<_> = self.scenery.tiles.iter().copied().collect();
        for ((x, y), mut tile) in tiles {
            tile.roads.retain(|road| {
                let Some(&[lat, lon]) = road.line.get(road.line.len() / 2) else { return false };
                if road.kind.is_path() {
                    near_paths(lat, lon)
                } else {
                    near_roads(lat, lon)
                }
            });
            footprints.append(&mut tile.footprints);
            if let Some(stage) = &mut self.refresh {
                if seen.insert([x, y]) {
                    // Fill a pre-existing hole immediately without duplicating
                    // geometry already visible from the previous generation.
                    let mut extra = MapTile {
                        areas: tile.areas.clone(),
                        waterways: tile.waterways.clone(),
                        roads: tile.roads.clone(),
                        crossings: tile.crossings.clone(),
                        labels: tile.labels.clone(),
                        ..Default::default()
                    };
                    self.scenery.add(x, y, &mut extra);
                }
                stage.map.add(x, y, &mut tile);
            } else if seen.insert([x, y]) {
                self.scenery.add(x, y, &mut tile);
            }
        }
        if let Some(stage) = &self.refresh {
            if !missing(keys, &stage.map.tiles).is_empty() {
                return footprints;
            }
            let next = self.refresh.take().unwrap().map;
            let old = super::scenery_with_cached_details(std::mem::take(&mut self.scenery));
            self.scenery = Scenery { tiles: next.tiles, areas: next.areas, roads: next.roads, waterways: next.waterways, crossings: next.crossings, labels: next.labels, ..old };
        }
        self.fetched_at = now_ms();
        self.format = SCENERY_FORMAT;
        footprints
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velopopuli_core::{
        gpx::{build_route, RawPoint},
        world::{Area, AreaKind, Road, RoadKind},
    };

    fn route() -> Route {
        build_route("map", &[7., 7.01].map(|lon| RawPoint { lat: 45., lon, ele: None })).unwrap()
    }

    fn city(n: u32) -> Tile {
        let mut tile = MapTile::default();
        for kind in [RoadKind::Tram, RoadKind::Rail, RoadKind::Main] {
            tile.roads.push(Road { kind, line: vec![[45., 7.], [45., 7.001]], oneway: false, bicycle: None });
        }
        tile.areas.push(Area { kind: AreaKind::Water, rings: vec![vec![[45., 7.], [45., 7.01], [45.001, 7.]]] });
        tile.footprints.push(Footprint { id: n as u64, height: 7., ..Default::default() });
        ((n, 1), tile)
    }

    #[tokio::test]
    async fn deadline_keeps_successes_and_skips_errors() {
        let input = stream::iter([Some(city(3)), None, Some(((1, 1), MapTile::default()))]).chain(stream::pending());
        let got = collect(input, Duration::from_millis(10)).await;
        assert_eq!(got.iter().map(|t| t.0).collect::<Vec<_>>(), [(1, 1), (3, 1)]);
    }

    #[test]
    fn cold_partial_map_survives_reload_and_requests_only_the_gap() {
        let keys: Vec<_> = (0..58).map(|i| (i, 1)).collect();
        let mut cache = CachedScenery::default();
        assert_eq!(cache.requests(&keys, now_ms()), keys);
        let r = route();
        let buildings = cache.accept_tiles(&r, &keys, (0..58).filter(|&i| i != 17).map(city).collect());
        assert_eq!((buildings.len(), cache.scenery.tiles.len(), cache.scenery.areas.len(), cache.scenery.roads.len()), (57, 57, 57, 171));
        let mut next: CachedScenery = serde_json::from_slice(&serde_json::to_vec(&cache).unwrap()).unwrap();
        assert_eq!(next.requests(&keys, now_ms()), [(17, 1)]);
        next.accept_tiles(&r, &keys, vec![city(17), city(17)]);
        assert_eq!((next.scenery.tiles.len(), next.scenery.areas.len(), next.scenery.roads.len()), (58, 58, 174));
        assert!(next.requests(&keys, now_ms()).is_empty());
    }

    #[test]
    fn stale_refresh_keeps_old_geometry_until_all_new_tiles_are_ready() {
        let keys = [(1, 1), (2, 1)];
        let r = route();
        let mut cache = CachedScenery::default();
        cache.scenery.mapped_fords.push([45., 7.]);
        cache.accept_tiles(&r, &keys, vec![city(1), city(2)]);
        cache.fetched_at = 1;
        assert_eq!(cache.requests(&keys, now_ms()), keys);
        cache.accept_tiles(&r, &keys, vec![((1, 1), MapTile::default())]);
        assert_eq!(cache.fetched_at, 1);
        assert_eq!(cache.scenery.roads.len(), 6);
        assert!(super::super::MapCoverage::new(1, None, Some(&cache)).stale);
        let mut next: CachedScenery = serde_json::from_slice(&serde_json::to_vec(&cache).unwrap()).unwrap();
        assert_eq!(next.requests(&keys, now_ms()), [(2, 1)]);
        next.accept_tiles(&r, &keys, vec![city(2)]);
        assert!(next.refresh.is_none());
        assert_eq!(next.scenery.roads.len(), 3);
        assert_eq!(next.scenery.mapped_fords, [[45., 7.]]);
        assert!(next.requests(&keys, now_ms()).is_empty());
    }
}
