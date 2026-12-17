use std::fs::File;

use serde::{Deserialize, Serialize};
use velopopuli_core::types::{Profile, RideSummary};

use crate::store::Store;

const PENDING_DELETE: &str = "pending-ride-delete";

#[derive(Deserialize, Serialize)]
struct PendingDelete {
    id: String,
    profile: Profile,
}

#[derive(Serialize)]
pub struct History {
    rides: Vec<RideSummary>,
    profile: Profile,
}

fn apply_delete(store: &Store, pending: PendingDelete, mut rides: Vec<RideSummary>) -> Result<History, String> {
    rides.retain(|ride| ride.id != pending.id);
    store.set("rides", &rides)?;
    store.set("profile", &pending.profile)?;
    store.del(PENDING_DELETE)?;
    Ok(History { rides, profile: pending.profile })
}

/// Serializes history access across app instances, then repairs interrupted writes.
pub fn lock(store: &Store) -> Result<File, String> {
    let lock = store.lock("ride-history")?;
    recover_delete(store)?;
    Ok(lock)
}

/// Reads the history as it will appear after any already requested deletion.
pub fn read_rides(store: &Store) -> Result<Vec<RideSummary>, String> {
    let _lock = store.lock("ride-history")?;
    let mut rides: Vec<RideSummary> = store.read("rides")?.unwrap_or_default();
    if let Some(pending) = store.read::<PendingDelete>(PENDING_DELETE)? {
        rides.retain(|ride| ride.id != pending.id);
    }
    Ok(rides)
}

fn recover_delete(store: &Store) -> Result<(), String> {
    if let Some(pending) = store.read::<PendingDelete>(PENDING_DELETE)? {
        apply_delete(store, pending, store.read("rides")?.unwrap_or_default())?;
    }
    Ok(())
}

/// Removes the record and its numeric contribution. Keep FIT files and earned achievements.
pub fn delete(store: &Store, id: &str) -> Result<History, String> {
    let _lock = lock(store)?;
    let rides: Vec<RideSummary> = store.read("rides")?.unwrap_or_default();
    let mut profile: Profile = store.read("profile")?.unwrap_or_default();
    let mut matching = rides.iter().filter(|ride| ride.id == id).peekable();
    if matching.peek().is_none() {
        return Ok(History { rides, profile });
    }
    for ride in matching {
        profile.rides = profile.rides.saturating_sub(1);
        profile.xp = profile.xp.saturating_sub(ride.xp);
        profile.total_distance = (profile.total_distance - ride.distance_m).max(0.0);
        profile.total_ascent = (profile.total_ascent - ride.ascent_m).max(0.0);
        profile.segment_prs = profile.segment_prs.saturating_sub(ride.segment_prs.len() as u64);
    }
    let pending = PendingDelete { id: id.into(), profile };
    store.set(PENDING_DELETE, &pending)?;
    apply_delete(store, pending, rides)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::sync::Arc;
    use velopopuli_core::gpx::demo_route;
    use velopopuli_core::ride::{RideEngine, RideInput};
    use velopopuli_core::types::Settings;

    #[test]
    fn deletion_preserves_other_rides_and_replays_after_a_partial_write() {
        let dir = std::env::temp_dir().join(format!("vp-delete-{}-{}", std::process::id(), crate::now_ms()));
        let store = Store::new(dir.clone());
        let settings = Settings { export_dir: dir.join("export").to_string_lossy().into_owned(), ..Settings::default() };
        let mut engine = RideEngine::new(Arc::new(demo_route()), &settings, None);
        for i in 0..900 {
            engine.tick(0.1, RideInput { power: 200.0, cadence: Some(90.0), hr: None }, 100 * i);
        }
        let ride = crate::session::save_ride(&store, &engine, &settings, "demo", "demo", false, &[]).unwrap().unwrap();
        let older = RideSummary { id: "another-ride".into(), ..ride.clone() };
        // A crash before clearing a saved checkpoint could previously duplicate the ID.
        store.set("rides", &vec![ride.clone(), ride.clone(), older]).unwrap();
        let mut lifetime: Profile = store.get("profile").unwrap();
        lifetime.rides += 1001;
        lifetime.xp += 1000 + ride.xp;
        lifetime.total_distance += 5000.0 + ride.distance_m;
        lifetime.total_ascent += 100.0 + ride.ascent_m;
        store.set("profile", &lifetime).unwrap();

        // A second process can see a pending deletion without replaying it.
        store.set(PENDING_DELETE, &PendingDelete { id: ride.id.clone(), profile: lifetime.clone() }).unwrap();
        assert_eq!(read_rides(&store).unwrap().len(), 1);
        assert_eq!(store.get::<Vec<RideSummary>>("rides").unwrap().len(), 3);
        assert!(store.get::<PendingDelete>(PENDING_DELETE).is_some());
        store.del(PENDING_DELETE).unwrap();

        let deleted = delete(&store, &ride.id).unwrap();
        assert_eq!(deleted.rides.len(), 1);
        assert_eq!(deleted.rides[0].id, "another-ride");
        assert_eq!(deleted.profile.rides, 1000);
        assert_eq!(deleted.profile.xp, 1000);
        assert!((deleted.profile.total_distance - 5000.0).abs() < 1e-8);
        assert!((deleted.profile.total_ascent - 100.0).abs() < 1e-8);
        assert_eq!(deleted.profile.badges, lifetime.badges);
        assert_eq!(delete(&store, &ride.id).unwrap().profile.xp, 1000);
        let fit = std::path::Path::new(&ride.file_path);
        assert!(fit.is_file());
        assert!(dir.join("export").join(fit.file_name().unwrap()).is_file());

        // The rides write succeeded before a crash, but the profile still needs updating.
        store.set(PENDING_DELETE, &PendingDelete { id: ride.id, profile: deleted.profile }).unwrap();
        store.set("profile", &lifetime).unwrap();
        drop(lock(&store).unwrap());
        drop(lock(&store).unwrap());
        assert_eq!(store.get::<Profile>("profile").unwrap().xp, 1000);
        assert_eq!(store.get::<Vec<RideSummary>>("rides").unwrap().len(), 1);

        let held = lock(&store).unwrap();
        let contender = OpenOptions::new().write(true).open(dir.join("data/.ride-history.lock")).unwrap();
        assert!(matches!(contender.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
        drop(held);
        contender.try_lock().unwrap();
        drop(contender);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
