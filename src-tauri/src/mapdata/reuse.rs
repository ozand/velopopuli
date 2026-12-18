//! An imported route keeps its own identity and settings. Only its map can
//! be seeded from an identical ride already in this profile's library.
use super::{Cached, CachedScenery, Store, FORMAT, SCENERY_FORMAT, WAY_TAGS};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct LibraryEntry {
    id: String,
}

#[derive(Deserialize)]
struct Recording {
    gpx: String,
}

fn same_gpx(a: &str, b: &str) -> bool {
    // The file picker and a browser text drop can differ in BOM and CRLF.
    // Do not match by title, bounding box, sourceGpx or a short hash alone.
    let a = a.strip_prefix('\u{feff}').unwrap_or(a);
    let b = b.strip_prefix('\u{feff}').unwrap_or(b);
    a == b || (a.ends_with('\n') == b.ends_with('\n') && a.lines().eq(b.lines()))
}

fn seed<T: Serialize>(store: &Store, id: &str, layer: &str, value: Option<T>) {
    let Some(value) = value else { return };
    let key = format!("{layer}-{id}");
    if !store.contains(&key) {
        if let Err(e) = store.set(&key, &value) {
            crate::diag::event("map", format!("Could not reuse imported {layer}: {e}"));
        }
    }
}

/// Copy layers independently so deleting either route cannot break the other.
/// Cache faults must never reject a valid GPX. Preserve formats, timestamps
/// and pending offsets for the normal offline upgrade and retry logic.
pub fn reuse_for_import(store: &Store, id: &str, gpx: &str) {
    let Some(routes) = store.get::<Vec<LibraryEntry>>("routes") else { return };
    let mut scenery = None;
    let mut buildings = None;
    for entry in routes {
        let other = entry.id;
        if other == id || !(store.contains(&format!("scenery-{other}")) || store.contains(&format!("buildings-{other}"))) {
            continue;
        }
        let Some(record) = store.get::<Recording>(&format!("route-{other}")) else { continue };
        if !same_gpx(&record.gpx, gpx) {
            continue;
        }
        if let Some(s) = store.get::<CachedScenery>(&format!("scenery-{other}")).filter(|s| {
            // Do not seed an empty failure and its retry cooldown.
            (4..=SCENERY_FORMAT).contains(&s.format) && s.scenery != Default::default()
        }) {
            let rank = |s: &CachedScenery| (s.scenery.tiles.len(), s.scenery.way_tags == WAY_TAGS, s.scenery.ways.len(), s.fetched_at);
            if scenery.as_ref().is_none_or(|old| rank(&s) > rank(old)) {
                scenery = Some(s);
            }
        }
        if let Some(b) =
            store.get::<Cached>(&format!("buildings-{other}")).filter(|b| (2..=FORMAT).contains(&b.format) && b.tile_count <= b.footprints.len() && (b.detailed || !b.footprints.is_empty()))
        {
            let rank = |b: &Cached| (b.detailed, b.footprints.iter().filter(|f| f.measured || f.levels.is_some()).count(), b.fetched_at);
            if buildings.as_ref().is_none_or(|old| rank(&b) > rank(old)) {
                buildings = Some(b);
            }
        }
    }
    seed(store, id, "scenery", scenery);
    seed(store, id, "buildings", buildings);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use velopopuli_core::world::Footprint;

    #[test]
    fn exact_recording_reuses_the_best_compatible_layers_independently() {
        let dir = std::env::temp_dir().join(format!("vp-reuse-{}", uuid::Uuid::new_v4()));
        let store = Store::new(dir.clone());
        let gpx = "<gpx>\n<route/>\n</gpx>";
        store.set("routes", &json!([{"id":"bad"},{"id":"new"},{"id":"old"},{"id":"other"}])).unwrap();
        for id in ["bad", "new", "old"] {
            store.set(&format!("route-{id}"), &json!({"gpx":gpx,"name":"different title"})).unwrap();
        }
        // A differently repaired route sharing an original recording is not a match.
        store.set("route-other", &json!({"sourceGpx":gpx,"gpx":"altered"})).unwrap();
        for (id, format, count) in [("bad", SCENERY_FORMAT + 1, 5), ("old", 8, 3), ("new", SCENERY_FORMAT, 1), ("other", SCENERY_FORMAT, 4)] {
            let mut s = CachedScenery { format, fetched_at: 21, surfaces_pending: vec![4000], ..Default::default() };
            s.scenery.tiles = (0..count).map(|i| [i, 1]).collect();
            store.set(&format!("scenery-{id}"), &s).unwrap();
        }
        let measured = Footprint { height: 15., measured: true, ..Default::default() };
        let detailed = Cached { format: 6, fetched_at: 31, detailed: true, footprints: vec![measured.clone()], ..Default::default() };
        store.set("buildings-new", &detailed).unwrap();
        store.set("buildings-old", &Cached { format: FORMAT, fetched_at: 44, tile_count: 1, footprints: vec![Footprint::default()], ..Default::default() }).unwrap();
        reuse_for_import(&store, "copy", &format!("\u{feff}{}", gpx.replace('\n', "\r\n")));
        let s = store.get::<CachedScenery>("scenery-copy").unwrap();
        assert_eq!((s.format, s.fetched_at, s.scenery.tiles.len(), s.surfaces_pending), (8, 21, 3, vec![4000]));
        let b = store.get::<Cached>("buildings-copy").unwrap();
        assert_eq!((b.format, b.fetched_at, b.footprints), (6, 31, vec![measured]));
        reuse_for_import(&store, "different", &format!("{gpx} "));
        assert!(!store.contains("scenery-different") && !store.contains("buildings-different"));
        store.del("buildings-new").unwrap();
        store.del("scenery-old").unwrap();
        reuse_for_import(&store, "copy", gpx);
        assert_eq!(store.get::<CachedScenery>("scenery-copy").unwrap().scenery.tiles.len(), 3);
        assert!(store.get::<Cached>("buildings-copy").unwrap().detailed);
        store.set("scenery-new", &CachedScenery { format: SCENERY_FORMAT, surfaces_tried_at: 42, ..Default::default() }).unwrap();
        store.set("buildings-old", &Cached { format: FORMAT, fetched_at: 44, ..Default::default() }).unwrap();
        reuse_for_import(&store, "empty", gpx);
        assert!(!store.contains("scenery-empty") && !store.contains("buildings-empty"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
