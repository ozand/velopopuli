//! Visual hints kept separately from grade, lane count and rolling resistance.
use super::Surface;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Edge {
    Shoulder,
    Parking,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Split {
    cycle: Surface,
    walk: Surface,
    cycle_width: f64,
    walk_width: f64,
    timber_walk: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct StreetAppearance {
    // Derived from the stored way at scene preparation, including older caches.
    #[serde(skip)]
    pub(crate) service_surface: Option<Surface>,
    pub(crate) lit: Option<bool>,
    condition: i8,
    edges: [Option<Edge>; 2],
    // A generic one-way shoulder follows the traffic side at render time.
    one_way_shoulder: i8,
    split: Option<Split>,
    reversed: bool,
}

fn segregated<'a>(tag: &impl Fn(&str) -> Option<&'a str>, highway: &str) -> bool {
    matches!(highway, "path" | "cycleway" | "footway") && tag("segregated") == Some("yes")
}

pub(super) fn ride_surface<'a>(tag: &impl Fn(&str) -> Option<&'a str>, highway: &str) -> Option<Surface> {
    let common = tag("surface").and_then(Surface::from_osm);
    if segregated(tag, highway) {
        tag("cycleway:surface").and_then(Surface::from_osm).or(common)
    } else {
        common
    }
}

impl Surface {
    pub(crate) fn pavement_colour(self) -> [f64; 3] {
        match self {
            Self::Asphalt => [0.30, 0.31, 0.33],
            Self::Concrete => [0.51, 0.51, 0.49],
            Self::Cobbles => [0.62, 0.58, 0.53],
            Self::Gravel => [0.55, 0.49, 0.40],
            Self::Dirt => [0.44, 0.36, 0.27],
        }
    }
}

impl StreetAppearance {
    pub(super) fn parse<'a>(tag: &impl Fn(&str) -> Option<&'a str>, highway: &str) -> Self {
        let lit = match tag("lit") {
            Some("yes" | "24/7") => Some(true),
            Some("no") => Some(false),
            _ => None,
        };
        let condition = match tag("smoothness") {
            Some("excellent") => -1,
            Some("intermediate") => 1,
            Some("bad" | "very_bad" | "horrible" | "very_horrible" | "impassable") => 2,
            _ => 0,
        };
        let mut result = Self { lit, condition, ..Default::default() };
        if segregated(tag, highway) {
            let width = |key| super::tagged_width(tag(key), None).filter(|v| *v <= 8.);
            result.split = ride_surface(tag, highway).zip(tag("footway:surface").and_then(Surface::from_osm)).map(|(cycle, walk)| Split {
                cycle,
                walk,
                cycle_width: width("cycleway:width").unwrap_or(2.),
                walk_width: width("footway:width").unwrap_or(1.5),
                timber_walk: tag("footway:surface") == Some("wood"),
            });
        }
        if matches!(highway, "path" | "cycleway" | "footway" | "pedestrian" | "steps" | "bridleway") {
            return result;
        }
        let shoulder = tag("shoulder");
        if shoulder == Some("yes") && ["shoulder:left", "shoulder:right", "shoulder:both"].iter().all(|k| tag(k).is_none()) {
            result.one_way_shoulder = match tag("oneway") {
                Some("yes" | "true" | "1") => 1,
                Some("-1") => -1,
                _ => 0,
            };
        }
        let edge = |side, parking, specific| {
            let present =
                tag(specific).or_else(|| tag("shoulder:both")).map_or(shoulder == Some(side) || shoulder == Some("both") || (shoulder == Some("yes") && result.one_way_shoulder == 0), |s| s == "yes");
            match tag(parking).or_else(|| tag("parking:both")) {
                Some("lane" | "street_side") => Some(Edge::Parking),
                _ if present => Some(Edge::Shoulder),
                _ => None,
            }
        };
        result.edges = [edge("left", "parking:left", "shoulder:left"), edge("right", "parking:right", "shoulder:right")];
        result
    }

    pub(super) fn empty(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn split_width(self) -> Option<f64> {
        self.split.map(|s| s.cycle_width + s.walk_width)
    }

    pub(crate) fn reversed(mut self) -> Self {
        self.edges.swap(0, 1);
        self.one_way_shoulder = -self.one_way_shoulder;
        if self.split.is_some() {
            self.reversed = !self.reversed;
        }
        self
    }

    pub(crate) fn tone(self) -> f32 {
        1.0 + f32::from(self.condition) * 0.12
    }

    // Fractions across a strip from right to left, in the same order as road vertices.
    // Segregation does not specify which side. Reserve an illustrative outer band
    // in the original way orientation, without ever steering the rider into it.
    pub(crate) fn bands(self, width: f64, left_traffic: bool, mut emit: impl FnMut(f64, f64, [f64; 3])) {
        if let Some(split) = self.split {
            let cycle = split.cycle.pavement_colour();
            let walk = if split.timber_walk { [0.52, 0.39, 0.26] } else { split.walk.pavement_colour() };
            let fraction = split.cycle_width / (split.cycle_width + split.walk_width);
            let (a, b, x) = if self.reversed { (walk, cycle, 1. - fraction) } else { (cycle, walk, fraction) };
            let margin = (0.035 / width).min(0.04);
            emit(0., x - margin, a);
            emit(x - margin, x + margin, [0.86; 3]);
            emit(x + margin, 1., b);
            return;
        }
        let mut edges = self.edges;
        if self.one_way_shoulder != 0 {
            let index = usize::from(left_traffic == (self.one_way_shoulder < 0));
            edges[index].get_or_insert(Edge::Shoulder);
        }
        for (i, edge) in edges.into_iter().enumerate() {
            let (size, colour) = match edge {
                Some(Edge::Shoulder) => (0.75, [0.34, 0.34, 0.33]),
                Some(Edge::Parking) => (1.8, [0.36, 0.39, 0.43]),
                None => continue,
            };
            let w = (size / width).min(0.18);
            let (from, to) = if i == 0 { (1. - w, 1.) } else { (0., w) };
            emit(from, to, colour);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::{parse_ways, MappedWay};
    use serde_json::json;

    fn way(tags: serde_json::Value) -> MappedWay {
        parse_ways(&json!({"elements":[{"tags":tags,"geometry":[{"lat":42.,"lon":3.},{"lat":42.001,"lon":3.}]}]}).to_string()).unwrap().remove(0)
    }

    fn bands(look: StreetAppearance, left_traffic: bool) -> Vec<(f64, f64, [f64; 3])> {
        let mut result = Vec::new();
        look.bands(10., left_traffic, |a, b, colour| result.push((a, b, colour)));
        result
    }

    #[test]
    fn street_appearance_keeps_the_rider_on_the_cycle_material() {
        let mut tags = json!({"highway":"path","surface":"paving_stones","cycleway:surface":"asphalt","footway:surface":"paving_stones","segregated":"yes"});
        let split = way(tags.clone());
        assert_eq!(split.surface, Some(Surface::Asphalt));
        assert_eq!(split.width, Some(3.5));
        tags["cycleway:width"] = json!("2.5");
        assert_eq!(way(tags.clone()).width, Some(4.));
        tags["width"] = json!("5");
        assert_eq!(way(tags.clone()).width, Some(5.));
        let look = split.street.unwrap().appearance;
        let forward = bands(look, false);
        let back = bands(look.reversed(), false);
        assert_eq!(forward.len(), 3);
        assert_ne!(forward[0].2, forward[2].2);
        assert_eq!(forward[0].2, back[2].2);
        assert!(forward[0].1 > 0.5 && back[2].0 < 0.5);
        assert_eq!(serde_json::from_str::<MappedWay>(&serde_json::to_string(&split).unwrap()).unwrap(), split);
        tags["segregated"] = json!("no");
        let shared = way(tags.clone());
        assert_eq!(shared.surface, Some(Surface::Cobbles));
        assert!(shared.street.is_none());
        tags["segregated"] = json!("yes");
        tags["footway:surface"] = json!("unknown");
        assert!(way(tags.clone()).street.is_none());
        tags["highway"] = json!("primary");
        assert_eq!(way(tags).surface, Some(Surface::Cobbles));
    }

    #[test]
    fn street_appearance_distinguishes_edges_without_changing_physics() {
        let plain = way(json!({"highway":"residential","surface":"asphalt","parking:both:restriction":"no_stopping","shoulder":"no"}));
        let marked = way(json!({"highway":"residential","surface":"asphalt","parking:right":"lane","shoulder":"left","smoothness":"bad"}));
        assert!(plain.street.is_none());
        assert_eq!(marked.surface, plain.surface);
        assert_eq!(marked.width, plain.width);
        let look = marked.street.unwrap().appearance;
        assert!(look.tone() > StreetAppearance::default().tone());
        assert_eq!(look.edges, [Some(Edge::Shoulder), Some(Edge::Parking)]);
        assert_eq!(look.reversed().edges, [Some(Edge::Parking), Some(Edge::Shoulder)]);
        assert_eq!(look.reversed().reversed(), look);
        let one = way(json!({"highway":"trunk","oneway":"yes","shoulder":"yes"})).street.unwrap().appearance;
        assert_eq!(bands(one, false)[0].0, 0.);
        assert_eq!(bands(one, true)[0].1, 1.);
        assert_eq!(bands(one.reversed(), false), bands(one, true));
    }
}
