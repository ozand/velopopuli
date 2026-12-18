use super::Footprint;
use serde::{Deserialize, Serialize};

/// Mapped use is retained separately from height provenance. An unknown
/// outline may look like a house locally without becoming a surveyed house.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuildingUse {
    #[default]
    Unknown,
    Home,
    Apartments,
    Utility,
    Hall,
    Other,
}

impl BuildingUse {
    pub(super) fn unknown(&self) -> bool {
        *self == Self::Unknown
    }

    pub(super) fn parse(kind: &str) -> Self {
        match kind {
            "house" | "detached" | "semidetached_house" | "bungalow" | "farm" | "terrace" | "chalet" | "cabin" => Self::Home,
            "apartments" | "dormitory" => Self::Apartments,
            "garage" | "garages" | "shed" | "hut" | "carport" | "kiosk" | "greenhouse" | "static_caravan" | "outbuilding" => Self::Utility,
            "barn" | "farm_auxiliary" | "industrial" | "warehouse" | "hangar" | "stable" | "cowshed" | "sty" => Self::Hall,
            "" | "yes" | "residential" | "building" => Self::Unknown,
            _ => Self::Other,
        }
    }
}

impl Footprint {
    /// Size indicates the footprint of a possible annex, never a tower.
    pub fn estimated_height(&self) -> f32 {
        let Some(&[lat, lon]) = self.ring.first() else { return 7. };
        let east = 111_195. * lat.to_radians().cos();
        let local = |p: [f64; 2]| ((p[1] - lon) * east, (p[0] - lat) * 111_195.);
        let mut area = 0.;
        let mut perimeter = 0.;
        for pair in self.ring.windows(2) {
            let (a, b) = (local(pair[0]), local(pair[1]));
            area += a.0 * b.1 - b.0 * a.1;
            perimeter += (b.0 - a.0).hypot(b.1 - a.1);
        }
        let area = area.abs() / 2.;
        if area < 110. || area / perimeter.max(1.) < 1. {
            4.
        } else {
            7.
        }
    }

    pub(super) fn fallback_height(&self, kind: &str) -> f32 {
        match self.use_kind {
            BuildingUse::Home if matches!(kind, "bungalow" | "cabin") => 4.,
            BuildingUse::Home => 6.5,
            BuildingUse::Apartments => 13.,
            BuildingUse::Utility => 3.,
            BuildingUse::Hall => 8.,
            _ => match kind {
                "retail" | "supermarket" | "school" => 8.,
                "hotel" | "office" | "commercial" | "hospital" | "university" | "public" | "civic" => 13.,
                "church" | "cathedral" | "chapel" | "mosque" | "temple" => 14.,
                _ => self.estimated_height(),
            },
        }
    }

    /// Format 6 saved no use tag. Recover the old fixed defaults where
    /// possible and recompute only the former 3*n+1 storey estimates.
    pub fn upgrade_estimate(&mut self) {
        if self.measured || self.levels.is_some() || self.use_kind != BuildingUse::Unknown {
            return;
        }
        let h = self.height - self.min_height;
        match h {
            3. => self.use_kind = BuildingUse::Utility,
            6.5 => self.use_kind = BuildingUse::Home,
            8. | 14. => self.use_kind = BuildingUse::Other,
            _ if (4. ..=37.).contains(&h) && (h - 1.) % 3. == 0. => self.height = self.min_height + self.estimated_height(),
            _ => {}
        }
    }
}

// A fixed-size neighbourhood histogram avoids scanning every footprint for
// each house. Only mapped evidence enters it, never a previous estimate.
use super::{Building, Buildings};
use crate::gpx::Route;
use crate::world::{AreaKind, Label, Scene};
use std::collections::{HashMap, HashSet};

const CELL: f64 = 100.;

fn cell((x, z): (f64, f64)) -> (i32, i32) {
    ((x / CELL).floor() as i32, (z / CELL).floor() as i32)
}

#[derive(Default)]
struct District {
    floors: HashMap<(i32, i32), [u32; 6]>,
    rural: HashSet<(i32, i32)>,
    urban: HashSet<(i32, i32)>,
    blocks: HashMap<(i32, i32), u16>,
}

// Ground plans of residential blocks tend to be substantial without
// the depth of a warehouse. Use a rotation-independent width proxy.
fn block_shape(b: &Building, area: f64) -> bool {
    if !(400. ..=4500.).contains(&area) || b.ring.len() < 3 {
        return false;
    }
    let perimeter: f64 = b.ring.iter().zip(b.ring.iter().cycle().skip(1)).map(|(a, b)| (a.0 - b.0).hypot(a.1 - b.1)).sum();
    (4. ..16.).contains(&(2. * area / perimeter.max(1.)))
}

impl District {
    fn observe(&mut self, b: &Building) {
        if b.part || b.min_height > 0. || matches!(b.use_kind, BuildingUse::Utility | BuildingUse::Hall | BuildingUse::Other) {
            return;
        }
        // Count original footprints once. Neither their guessed height
        // nor the result of applying this pass is evidence for neighbours.
        if b.use_kind != BuildingUse::Home && block_shape(b, b.area()) {
            let (x, z) = cell(b.centre);
            for i in x - 1..=x + 1 {
                for j in z - 1..=z + 1 {
                    let n = self.blocks.entry((i, j)).or_default();
                    *n = n.saturating_add(1);
                }
            }
        }
        let floors = if let Some(n) = b.levels {
            n
        } else if b.measured {
            ((b.height - 1.) / 3.).round().max(1.) as u16
        } else if b.use_kind == BuildingUse::Home {
            2
        } else {
            return;
        };
        self.floors.entry(cell(b.centre)).or_default()[usize::from(floors.clamp(1, 6)) - 1] += 1;
    }

    fn typical(&self, (x, z): (i32, i32)) -> Option<usize> {
        let mut counts = [0u32; 6];
        for i in x - 1..=x + 1 {
            for j in z - 1..=z + 1 {
                if let Some(bin) = self.floors.get(&(i, j)) {
                    for (n, mapped) in counts.iter_mut().zip(bin) {
                        *n += mapped;
                    }
                }
            }
        }
        let total: u32 = counts.iter().sum();
        if total < 3 {
            return None;
        }
        let mut seen = 0;
        counts
            .iter()
            .position(|&n| {
                seen += n;
                seen * 2 >= total
            })
            .map(|i| i + 1)
    }

    fn apply(&self, b: &mut Building, zone: Option<AreaKind>) {
        if b.part || b.min_height > 0. || b.use_kind != BuildingUse::Unknown || b.measured || b.levels.is_some() || !matches!(b.height, 4. | 7.) {
            return;
        }
        let area = b.area();
        let key = cell(b.centre);
        if matches!(zone, Some(AreaKind::Industrial | AreaKind::Farmyard)) {
            b.use_kind = if area < 70. { BuildingUse::Utility } else { BuildingUse::Hall };
            return;
        }
        let typical = self.typical(key);
        let rural = self.rural.contains(&key) || zone == Some(AreaKind::Allotments);
        let urban = zone == Some(AreaKind::Residential) || self.urban.contains(&key);
        let dense = self.blocks.get(&key).is_some_and(|&n| n >= if urban { 4 } else { 8 });
        if let Some(n) = typical.filter(|&n| n >= 3 && area >= 350. && b.height == 7. && zone != Some(AreaKind::Allotments)) {
            // Require a coherent local group. A lone tower cannot raise its neighbours.
            b.height = 3. * n as f64 + 1.;
            b.use_kind = BuildingUse::Apartments;
        } else if !rural && typical.is_none() && dense {
            if b.height == 7. && block_shape(b, area) {
                // Without independent land or settlement evidence, repeat
                // outlines alone can suggest at most three storeys.
                b.height = if !urban || area < 650. {
                    10.
                } else if area < 1200. {
                    13.
                } else {
                    16.
                };
                b.use_kind = BuildingUse::Apartments;
            } else if area < 450. {
                // An anonymous annex in a block is not evidence for a
                // cottage, front garden, parked car or pitched roof.
                b.use_kind = BuildingUse::Other;
            }
        } else if rural || typical.is_some_and(|n| n <= 2) || zone == Some(AreaKind::Residential) {
            if area < 45. {
                b.use_kind = BuildingUse::Utility;
                b.height = 3.;
            } else if area <= 400. {
                b.use_kind = BuildingUse::Home;
                if typical == Some(1) && area < 180. {
                    b.height = 4.;
                }
            } else if rural {
                b.use_kind = BuildingUse::Hall;
            }
        }
    }
}

impl Buildings {
    pub(in crate::world) fn fit_neighbourhood(&mut self, route: &Route, scene: &Scene, labels: &[Label]) {
        if self.count == 0 {
            return;
        }
        let mut district = District::default();
        // The outskirts can extend beyond mapped housing polygons. Only use
        // this wider area for planting, never for estimating a building's use.
        let mut outskirts = HashSet::new();
        for place in labels {
            let urban = match place.kind.as_str() {
                "city" | "town" | "suburb" => true,
                "village" | "hamlet" => false,
                _ => continue,
            };
            let at = route.to_local(place.at[0], place.at[1]);
            let (x, z) = cell(at);
            for i in x - 14..=x + 14 {
                for j in z - 14..=z + 14 {
                    let d = ((i as f64 + 0.5) * CELL - at.0).hypot((j as f64 + 0.5) * CELL - at.1);
                    if urban {
                        if d <= 1400. {
                            district.urban.insert((i, j));
                        }
                        continue;
                    }
                    if d <= 1400. {
                        outskirts.insert((i, j));
                    }
                    if d <= 600. {
                        district.rural.insert((i, j));
                    }
                }
            }
        }
        for b in self.by_chunk.values().flatten() {
            let (x, z) = b.centre;
            if !scene.industrial.at(x, z) && !scene.allotments.at(x, z) {
                district.observe(b);
            }
        }
        let mut groups = HashMap::<_, u8>::new();
        for b in self.by_chunk.values_mut().flatten() {
            let (x, z) = b.centre;
            let zone = if scene.industrial.at(x, z) {
                Some(AreaKind::Industrial)
            } else if scene.allotments.at(x, z) {
                Some(AreaKind::Allotments)
            } else if scene.residential.at(x, z) {
                Some(AreaKind::Residential)
            } else {
                None
            };
            district.apply(b, zone);
            self.yards.index(b);
            if b.part || b.min_height > 0. || b.height > 11. || !matches!(b.use_kind, BuildingUse::Home | BuildingUse::Unknown) {
                continue;
            }
            let (i, j) = cell(b.centre);
            for u in i - 2..=i + 2 {
                for v in j - 2..=j + 2 {
                    let key = (u, v);
                    if !outskirts.contains(&key) {
                        continue;
                    }
                    let d = ((u as f64 + 0.5) * CELL - x).hypot((v as f64 + 0.5) * CELL - z);
                    if d <= 175. {
                        let count = groups.entry(key).or_default();
                        *count = count.saturating_add(1);
                        if *count == 3 && district.typical(key).unwrap_or(1) <= 3 {
                            self.verges.insert(key);
                        }
                    }
                }
            }
        }
        // Reuse the same local settlement evidence for vegetation.
        self.villages = district.rural;
    }

    pub(in crate::world) fn rural_verge(&self, p: (f64, f64)) -> bool {
        self.verges.contains(&cell(p))
    }

    pub(in crate::world) fn has_verges(&self, x: f64, z: f64, size: f64) -> bool {
        let (i, j) = cell((x, z));
        let (u, v) = cell((x + size, z + size));
        (i..=u).any(|a| (j..=v).any(|b| self.verges.contains(&(a, b))))
    }

    pub(in crate::world) fn village_at(&self, p: (f64, f64)) -> bool {
        self.villages.contains(&cell(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn block(area: f64) -> Building {
        let w = area.sqrt();
        Building { ring: vec![(0., 0.), (w, 0.), (w, w), (0., w)], height: 7., ..Default::default() }
    }

    #[test]
    fn urban_evidence_needs_similar_neighbours_and_excludes_rural_or_surveyed_buildings() {
        let mut d = District::default();
        d.urban.insert((0, 0));
        let mut weak = block(800.);
        d.observe(&weak);
        d.apply(&mut weak, Some(AreaKind::Residential));
        assert_eq!(weak.height, 7.);
        for x in [-50., 50., 120.] {
            d.observe(&Building { centre: (x, 30.), ..block(850.) });
        }
        let mut urban = block(800.);
        d.apply(&mut urban, None);
        assert_eq!((urban.height, urban.use_kind), (13., BuildingUse::Apartments));
        let mut annex = block(200.);
        d.apply(&mut annex, Some(AreaKind::Residential));
        assert_eq!((annex.height, annex.use_kind), (7., BuildingUse::Other));
        for mut b in [
            Building { height: 7., measured: true, ..block(800.) },
            Building { levels: Some(2), ..block(800.) },
            Building { height: 18.5, ..block(800.) },
            Building { use_kind: BuildingUse::Home, ..block(800.) },
            Building { part: true, ..block(800.) },
            block(2400.),
        ] {
            let before = (b.height, b.use_kind);
            d.apply(&mut b, Some(AreaKind::Residential));
            assert_eq!((b.height, b.use_kind), before);
        }
        for zone in [AreaKind::Allotments, AreaKind::Farmyard, AreaKind::Industrial] {
            let mut b = block(800.);
            d.apply(&mut b, Some(zone));
            assert_eq!(b.height, 7.);
        }
        d.rural.insert((0, 0));
        let mut village = block(800.);
        d.apply(&mut village, Some(AreaKind::Residential));
        assert_eq!(village.height, 7.);
    }

    #[test]
    fn fallback_outlines_without_scenery_need_a_dense_block() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::World;
        use std::sync::Arc;
        let r = Arc::new(build_route("block", &[-0.005, 0.005].map(|lon| RawPoint { lat: 45., lon, ele: Some(100.) })).unwrap());
        let geo = |x, z| {
            let (lat, lon) = r.to_lat_lon(x, z);
            [lat, lon]
        };
        let mut footprints = Vec::new();
        for x in [5., 35., 65., 95.] {
            for z in [20., 80.] {
                footprints.push(Footprint { height: 7., ring: vec![geo(x, z), geo(x + 18., z), geo(x + 18., z + 45.), geo(x, z + 45.), geo(x, z)], ..Default::default() });
            }
        }
        let count = |f: &[Footprint]| {
            let w = World::with_map_course(r.clone(), None, 0., None, f, true);
            w.buildings.by_chunk.values().flatten().filter(|b| b.height == 10.).count()
        };
        assert_eq!(count(&footprints[..4]), 0);
        assert_eq!(count(&footprints), 8);
        footprints.reverse();
        assert_eq!(count(&footprints), 8);
        assert!(footprints.iter().all(|f| f.height == 7. && f.levels.is_none()));
    }

    #[test]
    fn use_and_legacy_estimates_respect_measured_parts() {
        for (tag, kind, h) in [("garage", BuildingUse::Utility, 3.), ("farm_auxiliary", BuildingUse::Hall, 8.), ("detached", BuildingUse::Home, 6.5), ("apartments", BuildingUse::Apartments, 13.)] {
            let from = |height| Footprint::from_osm(1, vec![], height, None, tag);
            let f = from(None);
            assert_eq!((f.use_kind, f.height), (kind, h));
            assert_eq!(from(Some(11.)).height, 11.);
            assert_eq!(serde_json::from_slice::<Footprint>(&serde_json::to_vec(&f).unwrap()).unwrap(), f);
        }
        let mut f = Footprint { height: 40., min_height: 3., part: true, ..Default::default() };
        f.upgrade_estimate();
        assert_eq!(f.height, 10.);
        f.height = 37.;
        f.measured = true;
        f.upgrade_estimate();
        assert_eq!(f.height, 37.);
    }

    #[test]
    fn neighbourhood_is_local_order_independent_and_preserves_known_floors() {
        for levels in [[5, 5, 20, 1], [1, 20, 5, 5]] {
            let mut d = District::default();
            d.rural.insert((0, 0));
            for n in levels {
                let b = Building { levels: Some(n), height: f64::from(n) * 3. + 1., ..block(800.) };
                d.observe(&b);
            }
            let mut large = block(600.);
            d.apply(&mut large, Some(AreaKind::Residential));
            assert_eq!(large.height, 16.);
            let mut small = block(200.);
            d.apply(&mut small, None);
            assert_eq!((small.height, small.use_kind), (7., BuildingUse::Home));
            let mut far = Building { centre: (1000., 0.), ..block(600.) };
            d.apply(&mut far, None);
            assert_eq!(far.height, 7.);
            let mut known = Building { levels: Some(6), height: 19., ..block(200.) };
            d.apply(&mut known, Some(AreaKind::Allotments));
            assert_eq!(known.height, 19.);
        }
    }

    #[test]
    fn one_tower_never_raises_an_estate_and_unmarked_halls_stay_low() {
        let mut d = District::default();
        d.observe(&Building { levels: Some(15), ..block(900.) });
        for _ in 0..10 {
            d.observe(&block(600.));
        }
        assert_eq!(d.typical((0, 0)), None);
        for zone in [AreaKind::Farmyard, AreaKind::Industrial] {
            let mut b = block(1051.);
            d.apply(&mut b, Some(zone));
            assert_eq!((b.height, b.use_kind), (7., BuildingUse::Hall));
        }
        let mut allotment = block(28.);
        d.apply(&mut allotment, Some(AreaKind::Allotments));
        assert_eq!(allotment.use_kind, BuildingUse::Utility);
        for _ in 0..3 {
            d.observe(&Building { levels: Some(1), ..block(120.) });
        }
        let mut b = block(155.);
        d.apply(&mut b, None);
        assert_eq!(b.height, 4.);
    }
}
