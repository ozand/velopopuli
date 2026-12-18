//! Index only small, ground-level homes after the neighbourhood pass.
//! The radius is a proximity hint, never a surveyed parcel boundary.
use super::{Building, BuildingUse, Buildings};
use std::collections::HashMap;

type Home = ((f64, f64), f64);
const CELL: f64 = 40.;
fn cell(x: f64, z: f64) -> (i32, i32) {
    ((x / CELL).floor() as i32, (z / CELL).floor() as i32)
}

#[derive(Default)]
pub(super) struct Yards(HashMap<(i32, i32), Vec<Home>>);
impl Yards {
    pub(super) fn index(&mut self, b: &Building) {
        if b.use_kind == BuildingUse::Home && !b.part && b.min_height == 0. && b.height <= 11. && b.levels.unwrap_or(1) <= 3 && b.radius <= 20. {
            self.0.entry(cell(b.centre.0, b.centre.1)).or_default().push((b.centre, b.radius));
        }
    }
}

impl Buildings {
    pub(in crate::world) fn yard_at(&self, x: f64, z: f64) -> Option<Home> {
        let (i, j) = cell(x, z);
        let mut closest = None;
        let mut best = 20.;
        for u in i - 1..=i + 1 {
            for v in j - 1..=j + 1 {
                for &house @ ((a, b), radius) in self.yards.0.get(&(u, v)).into_iter().flatten() {
                    let d = (x - a).hypot(z - b) - radius;
                    if d < best || (d == best && Some(house) < closest) {
                        best = d;
                        closest = Some(house);
                    }
                }
            }
        }
        closest
    }

    pub(in crate::world) fn homes_near(&self, cx: i32, cz: i32) -> impl Iterator<Item = Home> + '_ {
        let (x, z) = cell(cx as f64 * super::CHUNK, cz as f64 * super::CHUNK);
        let span = (super::CHUNK / CELL).ceil() as i32;
        (x - 1..=x + span).flat_map(move |i| (z - 1..=z + span).flat_map(move |j| self.yards.0.get(&(i, j)).into_iter().flatten().copied()))
    }
}
