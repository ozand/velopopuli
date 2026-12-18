//! What the route's road is like: what it is made of (tarmac, concrete, cobbles, gravel or
//! dirt) and how wide it is.
//!
//! OpenStreetMap records these in each road's `highway`, `surface`, `width` and `lanes` tags.
//! The vector tiles carry only a coarse road class, so the tags are asked of the Overpass API
//! for roads along and near the route; where no answer is to be had, both are guessed from the
//! class (a track is gravel and narrow, a main road tarmac and wide).

mod appearance;
pub(super) use appearance::StreetAppearance;

use serde::{Deserialize, Serialize};

use super::fields::{mapped_boundaries, MappedBoundary};
use crate::gpx::Route;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum Surface {
    #[default]
    Asphalt = 0,
    Concrete = 1,
    /// Setts, cobblestones and paving stones.
    Cobbles = 2,
    /// Gravel, compacted or loose, and other unpaved but made-up surfaces.
    Gravel = 3,
    /// Earth, grass, mud and sand; also the track drawn where the route leaves the mapped roads.
    Dirt = 4,
}

impl Surface {
    pub const ALL: [Surface; 5] = [Surface::Asphalt, Surface::Concrete, Surface::Cobbles, Surface::Gravel, Surface::Dirt];

    /// From an OpenStreetMap `surface` value; `None` for values that say nothing useful.
    pub fn from_osm(value: &str) -> Option<Surface> {
        Some(match value.split(';').next().unwrap_or("").trim() {
            "asphalt" | "paved" | "chipseal" | "metal" | "wood" | "rubber" | "tartan" => Surface::Asphalt,
            "concrete" | "concrete:plates" | "concrete:lanes" => Surface::Concrete,
            "sett" | "cobblestone" | "unhewn_cobblestone" | "cobblestone:flattened" | "paving_stones" | "paving_stones:lanes" | "bricks" | "stone" | "grass_paver" => Surface::Cobbles,
            "compacted" | "fine_gravel" | "gravel" | "unpaved" | "pebblestone" | "rock" | "shells" => Surface::Gravel,
            "dirt" | "ground" | "earth" | "grass" | "mud" | "sand" | "soil" | "woodchips" | "snow" | "ice" => Surface::Dirt,
            _ => return None,
        })
    }

    /// How much harder the surface is to roll over than smooth tarmac, as a multiple of the
    /// rider's own rolling resistance (their tyres on tarmac). Typical road-tyre values:
    /// tarmac 0.004, concrete 0.005, compacted gravel 0.008–0.012, setts 0.012–0.020,
    /// firm earth and grass 0.012–0.020.
    pub fn rolling_factor(self) -> f64 {
        match self {
            Surface::Asphalt => 1.0,
            Surface::Concrete => 1.25,
            Surface::Gravel => 2.5,
            Surface::Cobbles => 3.5,
            Surface::Dirt => 3.5,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Surface::Asphalt => "asphalt",
            Surface::Concrete => "concrete",
            Surface::Cobbles => "cobbles",
            Surface::Gravel => "gravel",
            Surface::Dirt => "dirt",
        }
    }
}

/// A stretch of the route on a trail rather than a road: an unpaved path, bridleway or footway,
/// steps, anything graded for mountain bikes, or the route's own track off the mapped network. Trails are narrow,
/// have no race barriers, and roll heavier the harder they are graded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Trail {
    /// Mountain-bike difficulty on OpenStreetMap's `mtb:scale`, S0 (easy) to S6, if known.
    pub grade: Option<u8>,
    /// The grade is estimated from a walking trail's hiking grade (or from steps), not mapped.
    #[serde(default)]
    pub estimated: bool,
}

impl Trail {
    /// How much harder than smooth tarmac a graded trail rolls, as a multiple of the rider's own
    /// rolling resistance: roots, rocks and steps cost more the higher the grade. `None` when
    /// ungraded, so the surface decides.
    pub fn rolling_factor(self) -> Option<f64> {
        self.grade.map(|g| match g {
            0 => 4.0,
            1 => 5.0,
            2 => 6.5,
            3 => 8.0,
            _ => 10.0,
        })
    }

    /// The fastest a graded trail is ridden, in m/s. Like the descent speed limit, it stands in
    /// for braking — here for roots, rocks, steps and tight turns — which the model can't see.
    pub fn max_speed(self) -> Option<f64> {
        self.grade.map(|g| {
            (match g {
                0 => 40.0,
                1 => 30.0,
                2 => 22.0,
                3 => 15.0,
                _ => 10.0,
            }) / 3.6
        })
    }

    /// "S2" for a graded trail, "~S2" for an estimated grade, "trail" otherwise.
    pub fn name(self) -> String {
        match (self.grade, self.estimated) {
            (Some(g), false) => format!("S{g}"),
            (Some(g), true) => format!("~S{g}"),
            (None, _) => "trail".to_string(),
        }
    }
}

/// The mountain-bike grade from `mtb:scale` ("2", "2+", "3-") or else `mtb:scale:imba` (0–4).
pub fn mtb_grade(scale: Option<&str>, imba: Option<&str>) -> Option<u8> {
    let first_digit = |v: &str, max: u32| v.trim().chars().next().and_then(|c| c.to_digit(10)).filter(|&d| d <= max).map(|d| d as u8);
    scale.and_then(|v| first_digit(v, 6)).or_else(|| imba.and_then(|v| first_digit(v, 4)))
}

/// A mountain-bike grade estimated from a walking trail's hiking grade (`sac_scale`). The scales
/// measure different things, but rough, steep, rocky paths are hard on either.
pub fn hiking_grade(sac_scale: Option<&str>) -> Option<u8> {
    Some(match sac_scale?.trim() {
        "hiking" => 0,
        "mountain_hiking" => 1,
        "demanding_mountain_hiking" => 2,
        "alpine_hiking" => 3,
        "demanding_alpine_hiking" | "difficult_alpine_hiking" => 4,
        _ => return None,
    })
}

/// Whether a mapped way is a trail: graded for mountain bikes; steps; a path or bridleway that
/// isn't paved (a tarmac shared path is ridden like a lane); or a footway that is plainly a
/// walking trail — unpaved by its tags, or with a hiking grade. (Most footways are town
/// pavements with no surface tagged, and stay roads.)
pub fn is_trail(highway: &str, surface: Option<Surface>, mtb: Option<u8>, hiking: Option<u8>) -> bool {
    let paved = matches!(surface, Some(Surface::Asphalt | Surface::Concrete | Surface::Cobbles));
    mtb.is_some()
        || match highway {
            "steps" => true,
            "path" | "bridleway" => !paved,
            "footway" => !paved && (matches!(surface, Some(Surface::Gravel | Surface::Dirt)) || hiking.is_some()),
            _ => false,
        }
}

/// The grade given to steps with none mapped: S2 is where the mountain-bike scale puts small steps.
pub const STEPS_GRADE: u8 = 2;

/// Width of a trail with no width mapped (singletrack), and the narrowest a trail is drawn.
pub const TRAIL_WIDTH: f64 = 1.5;
pub const TRAIL_MIN_WIDTH: f64 = 1.2;

/// Explicit bicycle access from Shortbread or the original OSM tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BicycleAccess {
    Allowed,
    Limited,
    Prohibited,
    UseSidepath,
}

impl BicycleAccess {
    pub(super) fn from_osm(value: &str) -> Option<Self> {
        Some(match value {
            "yes" | "designated" | "permissive" | "official" => Self::Allowed,
            "limited" | "private" | "customers" | "destination" | "dismount" => Self::Limited,
            "no" => Self::Prohibited,
            "use_sidepath" => Self::UseSidepath,
            _ => return None,
        })
    }

    /// The geometry still wins when a recorded track clearly uses the mapped way.
    pub fn match_penalty(self) -> f64 {
        match self {
            Self::Allowed => 0.0,
            Self::Limited => 0.4,
            Self::Prohibited | Self::UseSidepath => 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sidewalk {
    pub width: f64,
    pub kerb: f64,
}

/// Left to right in each direction of travel, forward lanes first.
/// A direction can use both turn arrows and a reserved bus lane.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) struct LanePaint {
    pub forward: u8,
    pub backward: u8,
    pub flags: [u8; 8],
}

impl LanePaint {
    pub const LEFT: u8 = 1;
    pub const THROUGH: u8 = 2;
    pub const RIGHT: u8 = 4;
    pub const BUS: u8 = 8;
}

pub(super) fn at_grade<'a>(tag: &impl Fn(&str) -> Option<&'a str>) -> bool {
    ["bridge", "tunnel"].iter().all(|key| tag(key).is_none_or(|value| value == "no")) && tag("layer").is_none_or(|v| v == "0")
}

fn lane_paint<'a>(tag: &impl Fn(&str) -> Option<&'a str>, total: u8, two_way: bool) -> Option<LanePaint> {
    if !at_grade(tag) || tag("lane_markings") == Some("no") || tag("lanes:both_ways").is_some_and(|v| v != "0") {
        return None;
    }
    let count = |key| tag(key).map(|s| s.trim().parse::<u8>().ok().filter(|n| *n <= total));
    let (a, b) = (count("lanes:forward"), count("lanes:backward"));
    let forward = if two_way {
        match (a, b) {
            (Some(Some(n)), _) => n,
            (None, Some(Some(n))) => total - n,
            (None, None) if total.is_multiple_of(2) => total / 2,
            _ => return None,
        }
    } else if tag("oneway") == Some("-1") {
        0
    } else {
        total
    };
    let backward = total - forward;
    if (two_way && (forward == 0 || backward == 0)) || a.is_some_and(|n| n != Some(forward)) || b.is_some_and(|n| n != Some(backward)) {
        return None;
    }
    let mut paint = LanePaint { forward, backward, flags: [0; 8] };
    for (n, start, dir) in [(forward, 0, "forward"), (backward, forward, "backward")] {
        if n == 0 {
            continue;
        }
        let lanes = &mut paint.flags[start as usize..(start + n) as usize];
        let value = |key: &str| tag(&format!("{key}:{dir}")).or_else(|| if two_way { None } else { tag(key) });
        if let Some(turns) = value("turn:lanes").filter(|s| s.split('|').count() == lanes.len()) {
            for (lane, turn) in lanes.iter_mut().zip(turns.split('|')) {
                for part in turn.split(';') {
                    *lane |= match part.trim() {
                        "left" | "slight_left" | "sharp_left" | "merge_to_left" => LanePaint::LEFT,
                        "through" => LanePaint::THROUGH,
                        "right" | "slight_right" | "sharp_right" | "merge_to_right" => LanePaint::RIGHT,
                        _ => 0,
                    };
                }
            }
        }
        let designated = value("bus:lanes").or_else(|| value("psv:lanes"));
        let reserved = value("lanes:bus").or_else(|| value("lanes:psv"));
        if let Some(list) = designated {
            let marked = list.split('|').filter(|v| v.trim() == "designated").count();
            if list.split('|').count() == lanes.len() && reserved.is_none_or(|s| s.parse::<usize>().ok() == Some(marked)) {
                for (lane, item) in lanes.iter_mut().zip(list.split('|')) {
                    if item.trim() == "designated" {
                        *lane |= LanePaint::BUS;
                    }
                }
            }
        } else if reserved.and_then(|s| s.parse::<u8>().ok()) == Some(n) {
            // A count alone cannot identify the side of a partial bus lane.
            for lane in lanes {
                *lane |= LanePaint::BUS;
            }
        }
    }
    paint.flags.iter().any(|&v| v != 0).then_some(paint)
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StreetDetail {
    #[serde(default, skip_serializing_if = "StreetAppearance::empty")]
    pub(super) appearance: StreetAppearance,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) paint: Option<LanePaint>,
    /// A mapped surface crossing on a walking or cycle way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub marked_crossing: bool,
    pub markings: Option<bool>,
    pub two_way_two_lane: bool,
    /// Number of lanes used for nearby road paint. One suppresses dividers on unmarked roads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adjacent_lanes: Option<u8>,
    /// Total traffic lanes on a known two-way street, independent of divider paint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traffic_lanes: Option<u8>,
    /// Sidewalks attached to the left and right edges in OSM way direction.
    pub sidewalks: [Option<Sidewalk>; 2],
}

impl StreetDetail {
    pub(super) fn placement_lanes(self) -> Option<u8> {
        self.traffic_lanes.filter(|count| (2..=8).contains(count)).or_else(|| self.two_way_two_lane.then_some(2))
    }
}

/// Direction pairs are forward and backward in the original OSM way order.
/// A signed bicycle route is weak matching evidence, never permission to ride.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CyclingDetail {
    pub route: [bool; 2],
    pub access: [Option<BicycleAccess>; 2],
    /// +1 or -1 for a required direction, 0 to permit contraflow, None to inherit traffic.
    pub oneway: Option<i8>,
}

/// Keep node identity alongside the geometry. Older cache entries have no topology.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WayNetwork {
    pub nodes: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) turns: Vec<Turn>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) indoor: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) restricted: bool,
}

impl WayNetwork {
    pub(super) fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.turns.is_empty() && !self.indoor && !self.restricted
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) struct Turn {
    pub via: u64,
    pub to: u64,
    pub only: bool,
}

/// A mapped road near the route and what its tags say, as `[lat, lon]` points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MappedWay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osm_id: Option<u64>,
    #[serde(default, skip_serializing_if = "WayNetwork::is_empty")]
    pub network: WayNetwork,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycling: Option<CyclingDetail>,
    /// The `highway` value: "primary", "residential", "track"…
    pub highway: String,
    #[serde(default)]
    pub surface: Option<Surface>,
    /// Carriageway width in metres, from `width` or else `lanes`.
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bicycle: Option<BicycleAccess>,
    /// Reserved cycling lanes on the left and right in OSM way direction, in metres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_lanes: Option<[Option<f64>; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub street: Option<StreetDetail>,
    /// Mountain-bike grade (`mtb:scale`), if mapped.
    #[serde(default)]
    pub mtb: Option<u8>,
    /// A mountain-bike grade estimated from the hiking grade (`sac_scale`), or for steps.
    #[serde(default)]
    pub hiking: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<super::stairs::Steps>,
    pub line: Vec<[f64; 2]>,
}

/// Version of what `MappedWay` holds, and of the boundaries asked for with them; caches from
/// older versions are fetched again.
pub const WAY_TAGS: u32 = 20;

/// Usual carriageway width in metres for an OpenStreetMap `highway` class.
pub fn highway_width(highway: &str) -> Option<f64> {
    Some(match highway {
        "motorway" | "trunk" => 7.5,
        "primary" => 7.0,
        "secondary" => 6.5,
        "tertiary" => 6.0,
        "motorway_link" | "trunk_link" | "primary_link" | "secondary_link" | "tertiary_link" => 4.5,
        "unclassified" | "residential" | "busway" => 5.0,
        "living_street" | "pedestrian" => 4.5,
        "service" => 3.5,
        "track" => 3.0,
        "cycleway" => 2.5,
        "path" | "footway" | "bridleway" | "steps" => 2.0,
        _ => return None,
    })
}

/// Whether a road of this OpenStreetMap `highway` class has a line painted down the middle.
pub fn highway_marked(highway: &str) -> bool {
    matches!(highway.trim_end_matches("_link"), "motorway" | "trunk" | "primary" | "secondary" | "tertiary")
}

/// How the route's road is drawn at each sample: `Surface as u8`, or `UNMARKED` for
/// tarmac without a centre line (anything smaller than a main road).
pub const UNMARKED: u8 = 5;
/// …or `TIMBER` for the planks of a log bridge on a trail.
pub const TIMBER: u8 = 6;
/// …or `SINGLETRACK` for a narrow earth trail: one worn line rather than a track's two ruts.
pub const SINGLETRACK: u8 = 7;
/// …or `FORD` for the stones of a ford's bed, under its water.
pub const FORD: u8 = 8;
/// …or `TRACK` for a velodrome's track: the côte d'azur, the measuring, sprinters' and stayers'
/// lines, painted with the inside of the track at the +offset edge (mirrored when ridden clockwise).
pub const TRACK: u8 = 9;
/// Road Ride asphalt with no paint mapped.
pub const PLAIN_ASPHALT: u8 = 10;
/// Earth trails narrower than this are singletrack; the off-map dirt track (3 m) is wider.
pub const SINGLETRACK_WIDTH: f64 = 2.5;

/// Width in metres from a `width` tag ("5", "5.5 m", "6m") or, failing that, a `lanes` tag.
pub fn tagged_width(width: Option<&str>, lanes: Option<&str>) -> Option<f64> {
    let metres = width.and_then(|w| w.trim().trim_end_matches('m').trim().replace(',', ".").parse::<f64>().ok()).filter(|w| (1.0..40.0).contains(w));
    let from_lanes = lanes.and_then(|l| l.trim().parse::<f64>().ok()).filter(|l| (1.0..=8.0).contains(l)).map(|l| l * 3.25 + 0.5);
    metres.or(from_lanes)
}

/// The narrowest and widest the route's road is drawn, whatever the map says.
pub const MIN_WIDTH: f64 = 2.4;
pub const MAX_WIDTH: f64 = 11.0;
/// Upper bound for Road Ride carriageways with eight explicitly mapped lanes.
pub(super) const MAX_CARRIAGEWAY_WIDTH: f64 = 8.0 * 3.25 + 0.5;

/// Hedges, walls and fences are asked for this far either side of the route.
pub const BOUNDARY_RADIUS_M: f64 = 120.0;

/// Extra carriageway detail is needed beside the ridden road, where it is visible.
const NEARBY_ROAD_DETAIL_RADIUS_M: f64 = 65.0;

/// The Overpass query for the route's nearby ways, fords and boundaries, plus
/// width and lane tags for adjacent carriageways in the wider corridor.
pub fn way_query(route: &Route, from: usize, to: usize, radius_m: f64, spacing_m: f64) -> String {
    let stride = ((spacing_m / route.step).round() as usize).max(1);
    let mut line: Vec<String> = (from..to).step_by(stride).map(|i| format!("{:.5},{:.5}", route.lat[i], route.lon[i])).collect();
    line.push(format!("{:.5},{:.5}", route.lat[to - 1], route.lon[to - 1]));
    let line = line.join(",");
    format!(
        concat!(
            "[out:json][timeout:25];way[\"highway\"](around:{nearby:.0},{line})->.bikeWays;",
            // Read only membership and role, never the geometry of a whole touring route.
            "rel(bw.bikeWays)[\"type\"=\"route\"][\"route\"=\"bicycle\"];out body;",
            "rel(bw.bikeWays)[\"type\"=\"restriction\"];out body;",
            "way[\"barrier\"~\"^(hedge|hedge_bank|wall|fence)$\"](around:{boundary:.0},{line})->.yardEdges;",
            "(way[\"highway\"](around:{radius:.0},{line});",
            "way.bikeWays[~\"^(lanes|width|est_width|lane_markings|bicycle|oneway:bicycle|cycleway|turn:lanes|bus:lanes|psv:lanes)(:.*)?$\"~\".+\"];",
            "way.bikeWays[\"crossing:island\"=\"yes\"];",
            // A promenade across the river may be tagged as a paved footway
            // without a separate sidewalk classification.
            "way.bikeWays[\"highway\"~\"^(footway|path)$\"][\"surface\"~\"^(asphalt|paved|paving_stones|concrete|sett|cobblestone)$\"];",
            "way.bikeWays[\"highway\"=\"cycleway\"];",
            "node[\"highway\"=\"crossing\"][\"crossing:island\"=\"yes\"](around:{nearby:.0},{line});",
            "way.bikeWays[\"segregated\"=\"yes\"];",
            "way.bikeWays[\"surface\"][\"highway\"~\"^(unclassified|residential|track|living_street)$\"];",
            "node[\"power\"~\"^(pole|tower)$\"](around:{nearby:.0},{line});",
            "node[\"man_made\"=\"utility_pole\"](around:{nearby:.0},{line});",
            "way[\"power\"~\"^(minor_line|line|cable)$\"](around:{nearby:.0},{line});",
            "way.bikeWays[\"service\"=\"driveway\"];",
            "way.bikeWays[\"highway\"=\"steps\"];",
            "way.bikeWays[\"lit\"~\"^(yes|no|24/7)$\"];",
            "way.bikeWays[~\"^(shoulder|parking)(:(left|right|both))?$\"~\".+\"];",
            "way[\"area:highway\"](around:{nearby:.0},{line});",
            "nw[\"barrier\"=\"kerb\"](around:{nearby:.0},{line});",
            "node[\"kerb\"](around:{nearby:.0},{line});",
            "node[\"tactile_paving\"=\"yes\"][\"highway\"=\"crossing\"](around:{nearby:.0},{line});",
            "node[\"natural\"=\"tree\"](around:{nearby:.0},{line});",
            "way[\"natural\"=\"tree_row\"](around:{nearby:.0},{line});",
            "node[\"highway\"~\"^(street_lamp|bus_stop|stop|give_way|traffic_signals)$\"](around:{nearby:.0},{line});",
            "node[\"traffic_sign\"](around:{nearby:.0},{line});",
            "node[\"public_transport\"=\"platform\"](around:{nearby:.0},{line});",
            "node[\"railway\"=\"tram_stop\"](around:{nearby:.0},{line});",
            "node[\"amenity\"=\"shelter\"][\"shelter_type\"=\"public_transport\"](around:{nearby:.0},{line});",
            "node[\"highway\"=\"crossing\"][~\"^(crossing|crossing:markings)$\"~\"^(unmarked|no|none)$\"](around:{radius:.0},{line});",
            "way[\"man_made\"~\"^(bridge|embankment|quay)$\"](around:{nearby:.0},{line});",
            "way[\"bridge\"][\"bridge\"!=\"no\"](around:{nearby:.0},{line});",
            "way[\"barrier\"~\"^(retaining_wall|railing|guard_rail)$\"](around:{nearby:.0},{line});",
            "way[\"footway\"=\"sidewalk\"](around:{nearby:.0},{line});",
            "nw[\"waterway\"~\"^(dam|weir|waterfall|lock_gate)$\"](around:{nearby:.0},{line});",
            "nw[\"ford\"][\"ford\"!=\"no\"](around:{radius:.0},{line});",
            ".yardEdges;node(w.yardEdges)[\"barrier\"~\"^(gate|lift_gate|swing_gate|sliding_gate|entrance|kissing_gate|stile)$\"];);out body geom;"
        ),
        radius = radius_m,
        nearby = NEARBY_ROAD_DETAIL_RADIUS_M,
        boundary = BOUNDARY_RADIUS_M,
        line = line,
    )
}

#[derive(Deserialize)]
pub(super) struct Reply {
    remark: Option<String>,
    pub elements: Vec<Element>,
}

impl Reply {
    pub(super) fn parse(json: &str) -> Result<Self, String> {
        let reply: Self = serde_json::from_str(json).map_err(|e| format!("Unexpected reply from the OpenStreetMap server: {e}"))?;
        if let Some(reason) = reply.remark.as_ref().filter(|text| !text.trim().is_empty()) {
            return Err(reason.clone());
        }
        Ok(reply)
    }
}

#[derive(Deserialize)]
pub(super) struct Element {
    pub id: Option<u64>,
    #[serde(default)]
    members: Vec<RouteMember>,
    #[serde(default)]
    pub(super) nodes: Vec<u64>,
    #[serde(default)]
    pub tags: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub geometry: Vec<Point>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

#[derive(Deserialize)]
struct RouteMember {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "ref")]
    id: u64,
    #[serde(default)]
    role: String,
}

/// Only unambiguous via-node restrictions apply. A via-way or time-dependent
/// relation needs information that a recorded GPX match cannot provide.
fn turn_restriction(e: &Element) -> Option<(u64, Turn)> {
    let tag = |key: &str| e.tags.get(key).map(String::as_str);
    if tag("type") != Some("restriction") || e.members.len() != 3 || e.tags.keys().any(|k| k.starts_with("restriction") && k.ends_with(":conditional")) {
        return None;
    }
    let kind = match tag("restriction:bicycle") {
        Some(value) => value,
        None if tag("except").is_some_and(|v| v.split(';').any(|s| s.trim() == "bicycle")) => return None,
        None => tag("restriction")?,
    };
    let only = match kind {
        "no_right_turn" | "no_left_turn" | "no_straight_on" | "no_u_turn" | "no_entry" | "no_exit" => false,
        "only_right_turn" | "only_left_turn" | "only_straight_on" => true,
        _ => return None,
    };
    let member = |role: &str, kind: &str| e.members.iter().find(|m| m.role == role && m.kind == kind).map(|m| m.id);
    let from = member("from", "way")?;
    let via = member("via", "node")?;
    let to = member("to", "way")?;
    // A same-way U-turn is ambiguous without a directed edge pair.
    (from != to).then_some((from, Turn { via, to, only }))
}

fn bicycle_routes(elements: &[Element]) -> std::collections::HashMap<u64, [bool; 2]> {
    let mut routes = std::collections::HashMap::new();
    for e in elements.iter().filter(|e| e.tags.get("route").is_some_and(|route| route == "bicycle")) {
        for member in e.members.iter().filter(|m| m.kind == "way") {
            let roles = routes.entry(member.id).or_insert([false; 2]);
            roles[0] |= member.role != "backward";
            roles[1] |= member.role != "forward";
        }
    }
    routes
}

fn cycling_detail<'a>(tag: impl Fn(&str) -> Option<&'a str>, route: [bool; 2]) -> Option<CyclingDetail> {
    let access = ["bicycle:forward", "bicycle:backward"].map(|key| tag(key).and_then(BicycleAccess::from_osm));
    let opposite =
        ["cycleway", "cycleway:left", "cycleway:right", "cycleway:both"].iter().any(|key| matches!(tag(key), Some("opposite" | "opposite_lane" | "opposite_track" | "opposite_share_busway")));
    let oneway = match tag("oneway:bicycle") {
        Some("no" | "0" | "false") => Some(0),
        Some("yes" | "1" | "true") => Some(1),
        Some("-1") => Some(-1),
        _ if opposite => Some(0),
        _ => None,
    };
    let detail = CyclingDetail { route, access, oneway };
    (detail != CyclingDetail::default()).then_some(detail)
}

#[derive(Deserialize)]
pub(super) struct Point {
    pub lat: f64,
    pub lon: f64,
}

/// A generic `cycleway=lane` leaves the side unspecified. Only draw lanes with an explicit side.
fn cycle_lanes<'a>(tag: impl Fn(&str) -> Option<&'a str>) -> Option<[Option<f64>; 2]> {
    let both = tag("cycleway:both");
    let lane = |side, width| (tag(side).or(both) == Some("lane")).then(|| tagged_width(tag(width).or_else(|| tag("cycleway:both:width")), None).unwrap_or(1.5));
    let lanes = [lane("cycleway:left", "cycleway:left:width"), lane("cycleway:right", "cycleway:right:width")];
    lanes.iter().any(Option::is_some).then_some(lanes)
}

/// Lane counts belong to the individual way, including both directions on
/// an undivided street. A partial set of directional tags is insufficient.
fn lane_count<'a>(tag: &impl Fn(&str) -> Option<&'a str>) -> Option<u8> {
    let count = |value: &str| value.trim().parse::<u8>().ok().filter(|n| (1..=8).contains(n));
    if let Some(total) = tag("lanes") {
        return count(total);
    }
    match tag("oneway") {
        Some("yes" | "1" | "true") => return count(tag("lanes:forward")?),
        Some("-1") => return count(tag("lanes:backward")?),
        _ => {}
    }
    let forward = count(tag("lanes:forward")?)?;
    let backward = count(tag("lanes:backward")?)?;
    let centre = tag("lanes:both_ways").map_or(Some(0), |value| value.parse::<u8>().ok())?;
    (forward + backward).checked_add(centre).filter(|&n| n <= 8)
}

fn street_detail<'a>(tag: impl Fn(&str) -> Option<&'a str>, highway: &str) -> Option<StreetDetail> {
    let appearance = StreetAppearance::parse(&tag, highway);
    let ordinary_road = matches!(highway, "residential" | "unclassified" | "tertiary" | "secondary" | "primary");
    let motor_road = ordinary_road || highway.ends_with("_link") || matches!(highway, "motorway" | "trunk");
    if !motor_road {
        let path = matches!(highway, "footway" | "cycleway" | "path");
        let crossing = tag("footway") == Some("crossing") || tag("cycleway") == Some("crossing") || matches!(tag("crossing"), Some("marked" | "zebra" | "traffic_signals" | "uncontrolled"));
        let unmarked = matches!(tag("crossing"), Some("no" | "unmarked")) || matches!(tag("crossing:markings"), Some("no" | "none"));
        let structure = ["bridge", "tunnel"].iter().any(|key| tag(key).is_some_and(|value| value != "no")) || tag("layer").is_some_and(|v| v != "0");
        let marked_crossing = path && crossing && !unmarked && !structure;
        return (marked_crossing || !appearance.empty()).then_some(StreetDetail {
            appearance,
            paint: None,
            marked_crossing,
            markings: None,
            two_way_two_lane: false,
            adjacent_lanes: None,
            traffic_lanes: None,
            sidewalks: [None; 2],
        });
    }
    let two_way = matches!(tag("oneway"), None | Some("no" | "0" | "false")) && !matches!(tag("junction"), Some("roundabout" | "circular"));
    let lane_count = lane_count(&tag);
    let traffic_lanes = lane_count.filter(|&count| ordinary_road && two_way && count >= 2).and_then(|count| {
        let count_tag = |key| tag(key).map(|value| value.trim().parse::<u8>().ok());
        let center = count_tag("lanes:both_ways").unwrap_or(Some(0))?;
        let directional = count.checked_sub(center)?;
        let forward = count_tag("lanes:forward");
        let backward = count_tag("lanes:backward");
        let known_two_directions = match (forward, backward) {
            (Some(Some(a)), Some(Some(b))) => a > 0 && b > 0 && a.checked_add(b) == Some(directional),
            (None, None) => center == 0 && directional.is_multiple_of(2),
            (Some(Some(n)), None) | (None, Some(Some(n))) => n > 0 && n < directional,
            _ => false,
        };
        known_two_directions.then_some(count)
    });
    let two_way_two_lane = traffic_lanes == Some(2);
    let adjacent_lanes = if tag("lane_markings") == Some("no") { Some(1) } else { lane_count.or_else(|| highway.ends_with("_link").then_some(1)) };
    let markings = match tag("lane_markings") {
        Some("yes") if two_way_two_lane => Some(true),
        Some("no") => Some(false),
        _ if !two_way => Some(false),
        _ => None,
    };
    let sidewalk = |side, width, kerb, inherent| {
        let present = tag(side).or_else(|| tag("sidewalk:both")).map_or(inherent, |value| value == "yes");
        present.then(|| {
            let width = tagged_width(tag(width).or_else(|| tag("sidewalk:both:width")).or_else(|| tag("sidewalk:width")), None).unwrap_or(1.6).clamp(1.0, 4.0);
            let kerb = match tag(kerb).or_else(|| tag("kerb")) {
                Some("no" | "flush") => 0.0,
                Some("lowered") => 0.03,
                _ => 0.12,
            };
            Sidewalk { width, kerb }
        })
    };
    let sidewalks = [
        sidewalk("sidewalk:left", "sidewalk:left:width", "sidewalk:left:kerb", matches!(tag("sidewalk"), Some("left" | "both"))),
        sidewalk("sidewalk:right", "sidewalk:right:width", "sidewalk:right:kerb", matches!(tag("sidewalk"), Some("right" | "both"))),
    ];
    (!appearance.empty() || traffic_lanes.is_some() || markings.is_some() || adjacent_lanes.is_some() || sidewalks.iter().any(Option::is_some)).then_some(StreetDetail {
        appearance,
        paint: lane_count.and_then(|n| lane_paint(&tag, n, two_way)),
        marked_crossing: false,
        markings,
        two_way_two_lane,
        adjacent_lanes,
        traffic_lanes,
        sidewalks,
    })
}

/// Roads and their tags from an Overpass reply with or without OSM member IDs.
pub fn parse_ways(json: &str) -> Result<Vec<MappedWay>, String> {
    Ok(parse_way_details(json)?.roads)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InfrastructureKind {
    HydraulicBreak,
    CrossingIsland,
    Bridge,
    Span,
    Embankment,
    RetainingWall,
    Railing,
    Sidewalk,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Infrastructure {
    pub kind: InfrastructureKind,
    pub layer: i32,
    pub line: Vec<[f64; 2]>,
}

fn infrastructure(e: &Element) -> Option<Infrastructure> {
    use InfrastructureKind::*;
    let tag = |key: &str| e.tags.get(key).map(String::as_str);
    let feature = if matches!(tag("waterway"), Some("dam" | "weir" | "waterfall" | "lock_gate")) { Some(HydraulicBreak) } else { (tag("crossing:island") == Some("yes")).then_some(CrossingIsland) };
    if let Some(kind) = feature.filter(|_| at_grade(&tag)) {
        let line: Vec<_> = e.lat.zip(e.lon).map(|(lat, lon)| [lat, lon]).into_iter().chain(e.geometry.iter().map(|p| [p.lat, p.lon])).collect();
        return (!line.is_empty()).then_some(Infrastructure { kind, layer: 0, line });
    }
    let kind = match (tag("man_made"), tag("barrier")) {
        (Some("bridge"), _) => Bridge,
        (Some("embankment" | "quay"), _) => Embankment,
        (_, Some("retaining_wall")) => RetainingWall,
        (_, Some("railing" | "guard_rail")) => Railing,
        // The general barrier query already includes fences on both banks.
        (_, Some("fence")) if tag("fence_type") == Some("railing") => Railing,
        _ if tag("bridge").is_some_and(|v| v != "no") && (tag("highway").is_some() || matches!(tag("railway"), Some("rail" | "tram" | "light_rail"))) => Span,
        _ if at_grade(&tag)
            && (tag("footway") == Some("sidewalk")
                || (matches!(tag("highway"), Some("footway" | "path" | "cycleway"))
                    && tag("footway") != Some("crossing")
                    && tag("cycleway") != Some("crossing")
                    && matches!(tag("surface").and_then(Surface::from_osm), Some(Surface::Asphalt | Surface::Concrete | Surface::Cobbles)))) =>
        {
            Sidewalk
        }
        _ => return None,
    };
    let layer = match tag("layer") {
        Some(value) => value.parse().ok()?,
        None => i32::from(matches!(kind, Bridge | Span)),
    };
    let line: Vec<_> = e.geometry.iter().map(|p| [p.lat, p.lon]).collect();
    if line.len() < 2 || (kind == Bridge && (line.len() < 4 || line.first() != line.last())) {
        return None;
    }
    Some(Infrastructure { kind, layer, line })
}

#[derive(Default)]
pub struct WayDetails {
    pub utilities: Vec<super::Utility>,
    /// Original outlines superseded by gate fragments during a partial refresh.
    pub replaced_boundaries: Vec<Vec<[f64; 2]>>,
    pub paving: Vec<super::Paving>,
    pub objects: Vec<super::StreetObject>,
    pub infrastructure: Vec<Infrastructure>,
    pub roads: Vec<MappedWay>,
    pub boundaries: Vec<MappedBoundary>,
    pub fords: Vec<[f64; 2]>,
}

/// The connected road, field boundary and ford layers returned by [`way_query`].
pub fn parse_way_details(json: &str) -> Result<WayDetails, String> {
    let reply = Reply::parse(json)?;
    let mut details = WayDetails::default();
    details.boundaries = mapped_boundaries(&reply.elements, &mut details.replaced_boundaries);
    let routes = bicycle_routes(&reply.elements);
    let mut turns = std::collections::HashMap::<_, Vec<_>>::new();
    for (from, restriction) in reply.elements.iter().filter_map(turn_restriction) {
        turns.entry(from).or_default().push(restriction);
    }
    // A crossing node can explicitly override the default on its enclosing footway.
    let unmarked: Vec<_> = reply
        .elements
        .iter()
        .filter(|e| {
            e.tags.get("highway").is_some_and(|v| v == "crossing")
                && (matches!(e.tags.get("crossing").map(String::as_str), Some("unmarked" | "no")) || matches!(e.tags.get("crossing:markings").map(String::as_str), Some("no" | "none")))
        })
        .filter_map(|e| e.lat.zip(e.lon).map(|(lat, lon)| [lat, lon]))
        .collect();
    for element in reply.elements {
        details.utilities.extend(super::Utility::parse(&element));
        details.paving.extend(super::paving::parse(&element));
        if let Some(mut way) = mapped_way(&element, element.id.and_then(|id| routes.get(&id).copied()).unwrap_or_default()) {
            if way.street.is_some_and(|s| s.marked_crossing) && way.line.iter().any(|p| unmarked.contains(p)) {
                way.street = way.street.filter(|s| !s.appearance.empty()).map(|mut s| {
                    s.marked_crossing = false;
                    s
                });
            }
            if let Some(rules) = way.osm_id.and_then(|id| turns.remove(&id)) {
                way.network.turns = rules.into_iter().filter(|t| way.network.nodes.contains(&t.via)).collect();
            }
            details.roads.push(way);
        }
        details.objects.extend(super::objects::parse(&element));
        details.infrastructure.extend(infrastructure(&element));
        details.fords.extend(mapped_ford(&element));
    }
    Ok(details)
}

fn mapped_way(e: &Element, route: [bool; 2]) -> Option<MappedWay> {
    // A mapped area boundary is never a routable centreline.
    if e.geometry.len() < 2 || e.tags.contains_key("area:highway") || e.tags.get("area").is_some_and(|v| v == "yes") {
        return None;
    }
    let tag = |k: &str| e.tags.get(k).map(String::as_str);
    let highway = tag("highway")?;
    let street = street_detail(tag, highway);
    Some(MappedWay {
        osm_id: e.id,
        network: WayNetwork {
            nodes: if e.nodes.len() == e.geometry.len() && !e.nodes.contains(&0) { e.nodes.clone() } else { Vec::new() },
            indoor: matches!(tag("indoor"), Some("yes" | "1" | "true" | "corridor" | "room" | "area")),
            restricted: matches!(tag("access"), Some("private" | "no" | "permit" | "customers")) || matches!(tag("bicycle"), Some("private" | "permit" | "customers")),
            ..Default::default()
        },
        cycling: cycling_detail(tag, route),
        highway: highway.to_string(),
        surface: appearance::ride_surface(&tag, highway),
        width: tagged_width(tag("width").or(tag("est_width")), tag("lanes"))
            .or_else(|| street.and_then(|s| s.appearance.split_width()))
            .or_else(|| lane_count(&tag).map(|lanes| f64::from(lanes) * 3.25 + 0.5))
            .or_else(|| highway.ends_with("_link").then(|| highway_width(highway)).flatten()),
        bicycle: tag("bicycle").and_then(BicycleAccess::from_osm),
        cycle_lanes: cycle_lanes(tag),
        street,
        mtb: mtb_grade(tag("mtb:scale"), tag("mtb:scale:imba")),
        steps: super::stairs::Steps::parse(highway, tag),
        hiking: hiking_grade(tag("sac_scale")).or((tag("highway") == Some("steps")).then_some(STEPS_GRADE)),
        line: e.geometry.iter().map(|p| [p.lat, p.lon]).collect(),
    })
}

/// Mapped fords are points or short ways. Treat a way as one crossing at its middle.
fn mapped_ford(e: &Element) -> Option<[f64; 2]> {
    if e.tags.get("ford").is_none_or(|tag| tag == "no") {
        return None;
    }
    if let Some((lat, lon)) = e.lat.zip(e.lon) {
        return Some([lat, lon]);
    }
    let middle = e.geometry.len() / 2;
    let a = e.geometry.get(middle)?;
    let b = &e.geometry[e.geometry.len().saturating_sub(1) / 2];
    Some([(a.lat + b.lat) / 2.0, (a.lon + b.lon) / 2.0])
}

/// Evens out a width per sample: a median over `window` samples drops stray values, then a
/// running mean over the same span tapers the changes from one width to the next.
pub fn smooth_widths(widths: &mut [f64], window: usize) {
    let n = widths.len();
    let half = window / 2;
    if n == 0 || half == 0 {
        return;
    }
    let median: Vec<f64> = (0..n)
        .map(|i| {
            let mut w: Vec<f64> = widths[i.saturating_sub(half)..(i + half + 1).min(n)].to_vec();
            w.sort_by(f64::total_cmp);
            w[w.len() / 2]
        })
        .collect();
    let mut sum = vec![0.0; n + 1];
    for i in 0..n {
        sum[i + 1] = sum[i] + median[i];
    }
    for (i, w) in widths.iter_mut().enumerate() {
        let (a, b) = (i.saturating_sub(half), (i + half + 1).min(n));
        *w = (sum[b] - sum[a]) / (b - a) as f64;
    }
}

/// Stretches shorter than this are taken to be mapping noise (a patch at a junction,
/// a bridge deck tagged differently) and given the surface of the road either side.
pub const MIN_RUN_M: f64 = 30.0;

/// Merges runs of the same surface shorter than `min_samples` into what comes before them
/// (or, at the very start, after them).
pub fn tidy<T: Copy + PartialEq>(surfaces: &mut [T], min_samples: usize) {
    let n = surfaces.len();
    let mut i = 0;
    while i < n {
        let mut j = i;
        while j < n && surfaces[j] == surfaces[i] {
            j += 1;
        }
        if j - i < min_samples && n > j - i {
            let fill = if i > 0 { surfaces[i - 1] } else { surfaces[j.min(n - 1)] };
            surfaces[i..j].fill(fill);
        }
        i = j;
    }
}

/// `(first sample, one past the last, value)` for each stretch of one surface (or look).
pub fn runs<T: Copy + PartialEq>(surfaces: &[T]) -> Vec<(usize, usize, T)> {
    let mut out: Vec<(usize, usize, T)> = Vec::new();
    for (i, &s) in surfaces.iter().enumerate() {
        match out.last_mut() {
            Some(last) if last.2 == s => last.1 = i + 1,
            _ => out.push((i, i + 1, s)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::demo_route;

    #[test]
    fn requests_tagged_adjacent_carriageways_without_expanding_the_full_query() {
        let route = demo_route();
        let query = way_query(&route, 0, route.n, 15.0, 25.0);
        assert!(query.contains(r#"way["highway"](around:15,"#));
        assert!(query.contains(r#"way["highway"](around:65,"#));
        assert!(query.contains("way.bikeWays[~"));
        assert!(query.contains(r#"way.bikeWays["highway"~"^(footway|path)$"]["surface"~"#));
        assert!(query.contains(r#"rel(bw.bikeWays)["type"="route"]["route"="bicycle"];out body;"#));
        assert!(query.contains(r#"rel(bw.bikeWays)["type"="restriction"];out body;"#));
        assert!(query.contains("node(w.yardEdges)"));
        assert!(query.contains("minor_line|line|cable") && query.contains("utility_pole"));
        assert!(query.contains(r#"way.bikeWays["service"="driveway"];"#));
        assert!(query.ends_with("out body geom;"));
        for tag in ["turn:lanes", "crossing:island", "tree_row", "street_lamp", "traffic_sign", "public_transport", "segregated", "area:highway", "kerb", "tactile_paving", "steps", "lit", "parking"] {
            assert!(query.contains(tag), "{tag}");
        }
        assert!(parse_way_details(r#"{"elements":[],"remark":"runtime error: timeout"}"#).is_err());
        assert!(query.contains(r#"nw["ford"]["ford"!="no"](around:15,"#));
        assert!(query.contains(r#"way["barrier"~"^(hedge|hedge_bank|wall|fence)$"](around:120,"#));
    }

    #[test]
    fn promenade_evidence_respects_surface_level_and_fence_kind() {
        let tags = serde_json::json!([
            {"highway":"footway","surface":"asphalt"},
            {"highway":"cycleway","surface":"concrete"},
            {"highway":"path","surface":"gravel"},
            {"highway":"footway","surface":"paved","layer":"1"},
            {"highway":"path","surface":"asphalt","tunnel":"yes"},
            {"highway":"footway","surface":"paved","footway":"crossing"},
            {"barrier":"fence","fence_type":"railing"},
            {"barrier":"fence","fence_type":"wood"}
        ]);
        let items: Vec<_> = tags
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                serde_json::json!({
                    "tags":t,"geometry":[{"lat":45.0,"lon":7.0},{"lat":45.001,"lon":7.0}]
                })
            })
            .collect();
        let data = parse_way_details(&serde_json::json!({"elements":items}).to_string()).unwrap();
        use InfrastructureKind::*;
        assert_eq!(data.infrastructure.iter().map(|e| e.kind).collect::<Vec<_>>(), [Sidewalk, Sidewalk, Railing]);
    }

    #[test]
    fn infrastructure_preserves_layers_and_rejects_open_outlines() {
        use InfrastructureKind::*;
        let a = serde_json::json!({"lat": 45., "lon": 7.});
        let b = serde_json::json!({"lat": 45.01, "lon": 7.});
        let c = serde_json::json!({"lat": 45., "lon": 7.01});
        let reply = serde_json::json!({"elements": [
            {"tags":{"man_made":"bridge","layer":"2"},"geometry":[a,b,c,a]},
            {"tags":{"man_made":"bridge"},"geometry":[a,b,c]},
            {"tags":{"railway":"tram","bridge":"yes","layer":"2"},"geometry":[b,a]},
            {"tags":{"man_made":"embankment"},"geometry":[a,b]},
            {"tags":{"barrier":"retaining_wall"},"geometry":[a,b]},
            {"tags":{"barrier":"railing"},"geometry":[a,b]},
            {"tags":{"highway":"footway","footway":"sidewalk"},"geometry":[a,b]},
            {"tags":{"highway":"footway","footway":"sidewalk","tunnel":"yes"},"geometry":[a,b]},
            {"tags":{"highway":"primary","bridge":"no"},"geometry":[a,b]}
        ]});
        let details = parse_way_details(&reply.to_string()).unwrap();
        let layers: Vec<_> = details.infrastructure.iter().map(|w| (w.kind, w.layer)).collect();
        assert_eq!(layers, [(Bridge, 2), (Span, 2), (Embankment, 0), (RetainingWall, 0), (Railing, 0), (Sidewalk, 0)]);
    }

    #[test]
    fn infrastructure_is_optional_in_cached_scenery() {
        let old = r#"{"tiles":[],"areas":[],"waterways":[],"crossings":[],"way_tags":10}"#;
        let scene: crate::world::Scenery = serde_json::from_str(old).unwrap();
        assert!(scene.infrastructure.is_empty());
        assert_ne!(scene.way_tags, WAY_TAGS);
    }

    #[test]
    fn keeps_adjacent_lane_count_separate_from_ridden_road_markings() {
        let nearby_way = |tags: serde_json::Value| {
            let response = serde_json::json!({"elements": [{
                "tags": tags,
                "geometry": [{"lat": 55.0, "lon": 37.0}, {"lat": 55.001, "lon": 37.0}]
            }]});
            parse_ways(&response.to_string()).unwrap().remove(0)
        };
        let measured = nearby_way(serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"3","width":"11.5 m"}));
        let estimated = nearby_way(serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"2"}));
        let unmarked = nearby_way(serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"3","lane_markings":"no"}));
        let invalid = nearby_way(serde_json::json!({"highway":"secondary","oneway":"yes","lanes":"3;4"}));

        assert_eq!(measured.width, Some(11.5));
        assert_eq!(measured.street.unwrap().adjacent_lanes, Some(3));
        assert_eq!(measured.street.unwrap().markings, Some(false));
        assert_eq!(estimated.width, Some(7.0));
        assert_eq!(estimated.street.unwrap().adjacent_lanes, Some(2));
        assert_eq!(unmarked.width, Some(10.25));
        assert_eq!(unmarked.street.unwrap().adjacent_lanes, Some(1));
        assert_eq!(invalid.street.unwrap().adjacent_lanes, None);
    }

    #[test]
    fn directional_lane_tags_and_unpainted_links_resolve_consistently() {
        let way = |tags: serde_json::Value| {
            let data = serde_json::json!({"elements":[{"tags":tags,"geometry":[{"lat":1.0,"lon":1.0},{"lat":1.0,"lon":1.001}]}]});
            let way = parse_ways(&data.to_string()).unwrap().remove(0);
            (way.width, way.street.and_then(|s| s.adjacent_lanes))
        };
        assert_eq!(way(serde_json::json!({"highway":"primary","lanes:forward":"3","lanes:backward":"2"})), (Some(16.75), Some(5)));
        assert_eq!(way(serde_json::json!({"highway":"primary","lanes:forward":"3"})), (None, None));
        assert_eq!(way(serde_json::json!({"highway":"primary","oneway":"yes","lanes:forward":"3"})), (Some(10.25), Some(3)));
        assert_eq!(way(serde_json::json!({"highway":"secondary_link"})), (Some(4.5), Some(1)));
    }

    #[test]
    fn separates_two_way_traffic_lanes_from_paint_and_one_way_roads() {
        let four_lane = street_detail(
            |key| match key {
                "lanes" => Some("4"),
                "lane_markings" => Some("no"),
                _ => None,
            },
            "unclassified",
        )
        .unwrap();
        assert_eq!(four_lane.adjacent_lanes, Some(1));
        assert_eq!(four_lane.placement_lanes(), Some(4));

        let one_way = street_detail(
            |key| match key {
                "lanes" => Some("4"),
                "oneway" => Some("yes"),
                _ => None,
            },
            "secondary",
        )
        .unwrap();
        assert_eq!(one_way.adjacent_lanes, Some(4));
        assert_eq!(one_way.placement_lanes(), None);

        let asymmetric = |key: &str| match key {
            "lanes" => Some("3"),
            "lanes:forward" => Some("2"),
            "lanes:backward" => Some("1"),
            _ => None,
        };
        assert_eq!(street_detail(asymmetric, "primary").unwrap().placement_lanes(), Some(3));
        assert_eq!(street_detail(|k| (k == "lanes").then_some("3"), "primary").unwrap().placement_lanes(), None);
    }

    #[test]
    fn older_street_detail_preserves_two_lane_placement_and_defaults_to_unknown() {
        let cached: StreetDetail = serde_json::from_str(r#"{"markings":false,"two_way_two_lane":false,"sidewalks":[null,null]}"#).unwrap();
        assert_eq!(cached.adjacent_lanes, None);
        assert_eq!(cached.traffic_lanes, None);
        assert_eq!(cached.placement_lanes(), None);
        let old_two_way = StreetDetail { two_way_two_lane: true, ..cached };
        assert_eq!(old_two_way.placement_lanes(), Some(2));
    }

    #[test]
    fn only_mapped_surface_crossings_receive_paint() {
        let marked = |extra: serde_json::Value, node: &str| {
            let mut tags = serde_json::json!({"highway":"footway","footway":"crossing"});
            tags.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let response = serde_json::json!({"elements":[
                {"tags":tags,"geometry":[{"lat":1.0,"lon":3.0},{"lat":2.0,"lon":3.0}]},
                {"tags":{"highway":"crossing","crossing":node},"lat":1.0,"lon":3.0}
            ]});
            parse_ways(&response.to_string()).unwrap()[0].street.is_some_and(|s| s.marked_crossing)
        };
        assert!(marked(serde_json::json!({}), "traffic_signals"));
        assert!(!marked(serde_json::json!({}), "unmarked"));
        for tags in [serde_json::json!({"footway":"sidewalk"}), serde_json::json!({"crossing:markings":"no"}), serde_json::json!({"bridge":"yes"}), serde_json::json!({"tunnel":"yes"})] {
            assert!(!marked(tags, "uncontrolled"));
        }
    }
}
