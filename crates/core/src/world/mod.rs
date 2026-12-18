//! Landscape generation. The UI only uploads these buffers to the GPU; all the
//! geometry — road ribbon, terrain chunks, the distant sheet — is computed here,
//! off the render thread.

mod appearance;
mod barriers;
mod berms;
mod buildings;
mod dem;
mod fields;
mod fords;
mod front_fences;
mod height;
mod landmarks;
mod mesh;
mod mvt;
mod objects;
mod pavement;
mod paving;
mod placement;
mod profiles;
mod quays;
mod riverfront;
mod road_match;
mod roads;
mod scenery;
mod stairs;
mod structures;
mod surface;
mod trees;
mod utilities;
mod vegetation;
mod venue;
mod water_clip;
mod water_levels;
mod yard_objects;

pub use appearance::Appearance;
pub use barriers::{barrier_model, BANNER_COLOURS, FENCE as BARRIER_FENCE, LOOKS as BARRIER_LOOKS, SECTION_M as BARRIER_SECTION_M};
pub use buildings::{overpass_query, parse_overpass, BuildingMesh, BuildingUse, Buildings, Footprint};
pub use dem::{align_dem, align_dem_with, reconcile_road_profile, Dem, TILE};
pub use fields::{parse_boundaries, Boundary, BoundaryDetail, MappedBoundary};
pub use fords::{FORD_DEPTH, FORD_MAX_SPEED, FORD_REACH, FORD_ROLLING};
pub use height::{HeightField, Probe, BRIDGE, OPEN, TUNNEL};
pub use landmarks::{landmarks, Landmark};
pub use mesh::TriMesh;
pub use mvt::{corridor_tiles, parse_building_tile, parse_tile, route_corridor, Label, MapTile, MAP_ZOOM};
pub use objects::StreetObject;
pub use paving::Paving;
pub use road_match::{match_road, match_road_with_preference};
pub use scenery::{route_structures, Area, AreaKind, Crossing, Deck, Overbridge, Road, RoadKind, Scene, Scenery, SceneryCounts, Waterway, WaterwayKind};
pub use stairs::Steps;
pub use structures::Structures;
pub use surface::{
    highway_marked, highway_width, hiking_grade, is_trail, mtb_grade, parse_way_details, parse_ways, runs as surface_runs, smooth_widths, tagged_width, way_query, BicycleAccess, CyclingDetail,
    Infrastructure, InfrastructureKind, MappedWay, Sidewalk, StreetDetail, Surface, Trail, WayDetails, WayNetwork, FORD, PLAIN_ASPHALT, SINGLETRACK, SINGLETRACK_WIDTH, TIMBER, TRACK, UNMARKED,
    WAY_TAGS,
};
pub use trees::{sprite_frame, tree_model, Climate as TreeClimate, BIRCH, BROADLEAF, BUSH, COLUMN, KINDS as TREE_KINDS, PINE, SPRITES_FROM, SPRITE_SPREAD, SPRUCE, TREE_FLOATS};
pub use utilities::Utility;
pub use venue::Venue;

use std::sync::Arc;

use serde::Serialize;

use crate::gpx::Route;
use height::{fbm, hash2, smoothstep, BLEND};

/// Side of a square terrain chunk in metres, and cells along each side.
pub const CHUNK: f64 = 240.0;
pub const CELLS: usize = 24;
/// The distant sheet: cells per side and cell size in metres.
pub const FAR_CELLS: usize = 96;
pub const FAR_CELL: f64 = 150.0;
/// The far sheet is at full height from here outward; chunks always reach beyond this.
const FAR_INNER: f64 = 1050.0;
pub const VIEW_CHUNKS: i32 = 6;
pub const ROAD_WIDTH: f64 = 6.5;
pub const ROAD_LIFT: f64 = 0.07;
/// The mapped pavement is visible here, so the route ribbon is omitted.
pub const ROAD_ON_MAP: u8 = 255;
/// Spots tried per chunk for trees outside mapped forest (woods where there is no map; a
/// quarter of them as trees in fields and hedges where there is).
const TREES_PER_CHUNK: i32 = 180;
/// A mapped forest is planted on a lattice of 5 m squares (four to a terrain cell); this
/// share of them get a tree, about 300 a hectare.
const FOREST_DENSITY: f64 = 0.75;
/// Vertices across the road ribbon.
pub const ROAD_SECTION: usize = 6;
/// How far the retaining wall under the embankment reaches down. It is buried on
/// level ground and shows only where the terrain falls away (hairpins, cuttings).
const WALL_DEPTH: f64 = 14.0;
/// Thickness of a bridge deck.
pub(crate) const DECK_DEPTH: f64 = 1.6;

/// Layout constants the renderer needs to interpret the mesh buffers.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldLayout {
    pub road_section: usize,
    pub chunk: f64,
    pub cells: usize,
    pub far_cells: usize,
    pub far_cell: f64,
    pub view_chunks: i32,
    pub road_width: f64,
    pub road_lift: f64,
}

pub const LAYOUT: WorldLayout =
    WorldLayout { road_section: ROAD_SECTION, chunk: CHUNK, cells: CELLS, far_cells: FAR_CELLS, far_cell: FAR_CELL, view_chunks: VIEW_CHUNKS, road_width: ROAD_WIDTH, road_lift: ROAD_LIFT };

/// Vertex buffers for a grid mesh; the index pattern is fixed, so the renderer builds it.
#[derive(Default)]
pub struct GridMesh {
    pub positions: Vec<f32>,
    pub normals: Vec<f32>,
    pub colors: Vec<f32>,
    /// Trees as `[x, y, z, yaw, width scale, height scale, kind, shade]` each (`TREE_FLOATS`),
    /// grouped by kind (so a renderer can draw each kind's run with its own model).
    pub trees: Vec<f32>,
    pub buildings: BuildingMesh,
    /// Water surfaces as loose triangles: positions, and a colour per vertex.
    pub water: Vec<f32>,
    pub water_colors: Vec<f32>,
    /// Other roads, paths and railways, lying on the ground. Painted in order, over the ground.
    pub roads: TriMesh,
}

pub struct RoadMesh {
    /// `ROAD_SECTION` vertices per route sample, left to right: wall base, embankment
    /// foot, tarmac edge, tarmac edge, embankment foot, wall base. A closed loop has one
    /// more section after the last sample: the first again, so the road joins up at the line.
    pub positions: Vec<f32>,
    pub uvs: Vec<f32>,
    /// How the road is drawn per route sample: `Surface as u8`, or `UNMARKED` for tarmac
    /// without a centre line.
    pub looks: Vec<u8>,
}

pub struct World {
    pub route: Arc<Route>,
    pub field: HeightField,
    water_levels: water_levels::WaterLevels,
    pub buildings: Buildings,
    pub scene: Scene,
    tree_line: f64,
    road_ride: bool,
    road_profiles: Vec<Vec<f64>>,
    junctions: pavement::Junctions,
    underpasses: pavement::Underpasses,
    ride_pavement: Vec<Option<f64>>,
    mapped_intervals: Vec<bool>,
    left_traffic: bool,
    original_track: bool,
    placement: Vec<f64>,
    /// A velodrome round the route, when the route is a built-in track.
    pub venue: Option<Venue>,
}

/// Made-up field boundaries are drawn in chunks whose middle is this close to the route.
const FIELDS_REACH: f64 = 1000.0;
/// In hedge country the route runs between hedge banks where it is this narrow or narrower (a
/// lane; side roads from the map tiles carry no width, so every minor road and track there
/// gets them), and only below this height: higher up, the lanes cross open moor.
const HOLLOWAY_WIDTH: f64 = 6.0;
const HOLLOWAY_TOP: f64 = 260.0;
/// …centred this far beyond the route's edge (clear of its barriers) or a side lane's.
const ROUTE_BANK_OFFSET: f64 = 2.4;
const SIDE_BANK_OFFSET: f64 = 1.6;
/// The share of a bank's pieces left open as a gateway.
const GATEWAYS: f64 = 0.03;
/// The share of a hedgerow's points (one every six metres) with a tree growing out of it.
const HEDGEROW_TREES: f64 = 0.05;

/// Depth of water over a lake or river bed, and how far its surface lies below the banks.
const WATER_DEPTH: f64 = 1.6;
const WATER_DROP: f64 = 0.5;
/// Near a ford (within this many metres), a stream is brought down to the ford's water level.
const FORD_STREAM_M: f64 = 15.0;
// Water colours, authored in sRGB: open water, and the shallows at the edge.
const WATER: [f64; 3] = [0.17, 0.36, 0.47];
const SHALLOWS: [f64; 3] = [0.30, 0.50, 0.55];
const FOREST_FLOOR: [f64; 3] = [0.20, 0.33, 0.16];
const BED: [f64; 3] = [0.36, 0.36, 0.30];

fn linear(c: [f64; 3]) -> [f32; 3] {
    c.map(|v| v.powf(2.2) as f32)
}

/// Height of the terrain mesh inside a padded chunk grid at `(fx, fz)` cells from its
/// corner, interpolated over the same two triangles per cell that the renderer draws.
fn on_mesh(grid: &[f64], pad: usize, fx: f64, fz: f64) -> f64 {
    let top = (pad - 1) as f64 - 1e-6;
    let (fx, fz) = (fx.clamp(0.0, top), fz.clamp(0.0, top));
    let (i, j) = (fx as usize, fz as usize);
    let (u, v) = (fx - i as f64, fz - j as f64);
    let at = |di: usize, dj: usize| grid[(j + dj) * pad + i + di];
    if u + v <= 1.0 {
        at(0, 0) + (at(1, 0) - at(0, 0)) * u + (at(0, 1) - at(0, 0)) * v
    } else {
        at(1, 1) + (at(0, 1) - at(1, 1)) * (1.0 - u) + (at(1, 0) - at(1, 1)) * (1.0 - v)
    }
}

impl World {
    pub fn new(route: Arc<Route>, dem: Option<Dem>, dem_offset: f64) -> Self {
        // Rough alpine tree line, falling with latitude.
        let tree_line = (3600.0 - route.lat0.abs() * 38.0).max(600.0);
        let field = HeightField::new(route.clone(), dem, dem_offset);
        Self {
            route,
            field,
            water_levels: Default::default(),
            buildings: Buildings::default(),
            scene: Scene::default(),
            tree_line,
            road_ride: false,
            road_profiles: Vec::new(),
            junctions: Default::default(),
            underpasses: Default::default(),
            ride_pavement: Vec::new(),
            mapped_intervals: Vec::new(),
            left_traffic: false,
            original_track: false,
            placement: Vec::new(),
            venue: None,
        }
    }

    /// A world with OpenStreetMap scenery (forests, water, bridges, tunnels) and buildings.
    /// The scenery comes first: bridges and tunnels reshape the ground the buildings stand on.
    pub fn with_map(route: Arc<Route>, dem: Option<Dem>, dem_offset: f64, scenery: Option<&Scenery>, footprints: &[Footprint]) -> Self {
        Self::with_map_course(route, dem, dem_offset, scenery, footprints, false)
    }

    pub fn with_map_course(route: Arc<Route>, dem: Option<Dem>, dem_offset: f64, scenery: Option<&Scenery>, footprints: &[Footprint], road_ride: bool) -> Self {
        let Some(scenery) = scenery else {
            let mut world = Self::new(route, dem, dem_offset).with_road_ride(road_ride).with_buildings(footprints);
            if road_ride {
                world.buildings.fit_neighbourhood(&world.route, &world.scene, &[]);
            }
            return world;
        };
        let mut scene = Scene::for_course(&route, scenery, road_ride);
        let tree_line = (3600.0 - route.lat0.abs() * 38.0).max(600.0);
        let mut field = HeightField::with_kinds(route.clone(), dem, dem_offset, scene.kinds.clone());
        field.settle_roads(road_ride);
        if road_ride {
            field.use_visual_ground(&scene.fords);
        }
        let water_levels = water_levels::WaterLevels::new(&route, &field, scenery);
        if road_ride {
            field.riverfront = riverfront::Riverfront::new(&water_levels, &scene, |(x, z)| field.roadbed_ground(x, z));
        }
        let mut junction_points = std::mem::take(&mut scene.profile_junctions);
        junction_points.extend(scene.profile_lines.iter().flat_map(|line| line.first().into_iter().chain(line.last()).copied()));
        let road_profiles =
            std::mem::take(&mut scene.profile_lines).into_iter().map(|line| profiles::corridor_profile(&line, profiles::NEARBY_PROFILE_RADIUS, |x, z| field.roadbed_ground(x, z))).collect();
        let mut world = Self {
            water_levels,
            route,
            field,
            buildings: Buildings::default(),
            scene,
            tree_line,
            road_ride,
            road_profiles,
            junctions: Default::default(),
            underpasses: Default::default(),
            ride_pavement: Vec::new(),
            mapped_intervals: Vec::new(),
            left_traffic: false,
            original_track: false,
            placement: Vec::new(),
            venue: None,
        };
        if road_ride {
            // First get the street grades. Where paths meet one another the
            // final junctions must use the adjusted path heights instead.
            world.junctions = world.find_junctions(junction_points.iter().copied());
            world.align_verges(scenery);
        }
        world.junctions = world.find_junctions(junction_points);
        world.ride_pavement = world.ride_pavement();
        world.mapped_intervals = world.mapped_intervals();
        if road_ride {
            // Fit the visible ribbon through gaps to the surrounding ground as well.
            // Determine the banks before fitting bridge decks to the visible surface.
            let line: Vec<_> = world.route.x.iter().copied().zip(world.route.z.iter().copied()).collect();
            let gap_grade = profiles::corridor_profile(&line, profiles::NEARBY_PROFILE_RADIUS, |x, z| world.field.roadbed_ground(x, z));
            world.fit_pavement_gaps(&gap_grade);
            world.field.fit_bridges(&world.ride_pavement);
            world.underpasses = world.find_underpasses();
            // Shared decks also affect the pavement immediately outside their
            // outlines. Resolve these approaches once the deck grade is known.
            if !world.scene.platforms.is_empty() || !world.underpasses.is_empty() {
                for i in 0..world.route.n {
                    let at = (world.route.x[i], world.route.z[i]);
                    if let Some(height) = world.ride_pavement[i] {
                        if let Some(y) = world.profiled_pavement_at(at) {
                            world.ride_pavement[i] = Some(y);
                        } else if let Some((top, weight)) = world.bridge_approach(at) {
                            world.ride_pavement[i] = Some(height + (top - height) * weight);
                        }
                    }
                }
            }
            world.scene.quays = quays::Quays::new(&world, scenery);
            world.placement = placement::positions(&world);
        }
        let mut world = world.with_buildings(footprints);
        world.buildings.fit_neighbourhood(&world.route, &world.scene, &scenery.labels);
        if road_ride {
            world.scene.utilities = utilities::Grid::prepare(&mut world, &scenery.utilities);
        }
        world
    }

    pub fn with_road_ride(mut self, road_ride: bool) -> Self {
        self.road_ride = road_ride;
        self.field.settle_roads(road_ride);
        self
    }

    pub fn with_left_traffic(mut self, left: bool) -> Self {
        if self.left_traffic != left {
            self.left_traffic = left;
            if self.road_ride {
                self.placement = placement::positions(&self);
            }
        }
        self
    }

    /// Keep a source track on its recorded line even when crossing mapped streets.
    pub fn with_original_track(mut self, original: bool) -> Self {
        self.original_track = original;
        self
    }

    /// Visual lateral offset in metres, positive to the rider's right.
    pub fn rider_offset(&self, sample: usize) -> f64 {
        if self.original_track {
            return 0.;
        }
        if let Some(&offset) = self.placement.get(sample) {
            return offset;
        }
        self.preferred_offset(sample)
    }

    fn preferred_offset(&self, sample: usize) -> f64 {
        let measured = self.route.roadside_offsets.get(sample).copied().unwrap_or_default();
        if measured != 0.0 && self.road_follows_map(sample) {
            let limit = (self.pavement_half(sample) - 1.0).max(0.0);
            return measured.clamp(-limit, limit);
        }
        let base = self.scene.rider_offsets.get(sample).copied().unwrap_or(0.0);
        let offset = if base == 0.0 { 0.0 } else { base * self.pavement_half(sample) / self.half_width(sample) };
        if self.left_traffic {
            -offset
        } else {
            offset
        }
    }

    /// Makes the route a velodrome's track: banked, painted and as wide as the track, with its
    /// grounds laid level and built on. Before the buildings, which stand on the ground.
    pub fn with_venue(mut self, track: crate::velodrome::Track, clockwise: bool) -> Self {
        let venue = Venue::new(track, clockwise, &self.route);
        let n = self.route.n;
        self.scene.widths = vec![track.width; n];
        self.scene.marked = vec![false; n];
        self.scene.trails = vec![None; n];
        self.scene.surfaces = vec![Surface::Asphalt; n];
        self.scene.fords.clear();
        self.scene.banks = venue.banks(&self.route);
        self.field.set_grounds(venue.grounds.clone());
        self.venue = Some(venue);
        self
    }

    /// Whether `(x, z)` is on a velodrome's grounds, where nothing grows or is made up.
    fn on_grounds(&self, x: f64, z: f64) -> bool {
        self.venue.as_ref().is_some_and(|v| v.grounds.outside(x, z) < 2.0)
    }

    /// Adds buildings (OpenStreetMap footprints) to the landscape.
    pub fn with_buildings(mut self, footprints: &[Footprint]) -> Self {
        self.buildings = Buildings::new(&self.route, &self.field, &self.scene.widths, footprints);
        self
    }

    /// Blend a lawn into the underlying terrain. The proximity radius never
    /// outlines a parcel or extends a driveway beyond its surveyed footprint.
    fn yard_cover(&self, x: f64, z: f64, access: bool) -> Option<([f64; 3], f64)> {
        let scene = &self.scene;
        if !self.road_ride
            || !(access || scene.residential.at(x, z) || scene.allotments.at(x, z))
            || scene.water.at(x, z)
            || scene.industrial.at(x, z)
            || scene.park.at(x, z)
            || scene.paving.contains((x, z))
        {
            return None;
        }
        let ((cx, cz), radius) = self.buildings.yard_at(x, z)?;
        let edge = (x - cx).hypot(z - cz) - radius;
        let seed = hash2(cx.round() as i32, cz.round() as i32);
        let lawn = [0.27 + 0.22 * seed, 0.51 + 0.17 * seed, 0.23 + 0.08 * seed];
        let blend = 1.0 - smoothstep(5., 20., edge);
        Some((lawn, blend * 0.9))
    }

    /// Ground colour for a vertex: meadow, rock on steep faces, scree and snow up high.
    fn shade(&self, x: f64, z: f64, height: f64, ny: f64, road_distance: f64, cover: Option<([f64; 3], f64)>) -> [f32; 3] {
        let steep = smoothstep(0.35, 0.75, 1.0 - ny * ny);
        let high = smoothstep(self.tree_line + 200.0, self.tree_line + 900.0, height);
        let tint = fbm(x / 130.0, z / 130.0) * 0.5 + 0.5;
        let mut c = [0.3 + 0.16 * tint, 0.5 + 0.08 * tint, 0.2 + 0.04 * tint];
        let mut mix = |target: [f64; 3], amount: f64| {
            for k in 0..3 {
                c[k] += (target[k] - c[k]) * amount;
            }
        };
        if let Some((colour, amount)) = cover {
            mix(colour, amount);
        }
        mix([0.5, 0.48, 0.45], steep.max(high * 0.7));
        mix([0.95, 0.96, 1.0], smoothstep(self.tree_line + 1000.0, self.tree_line + 1500.0, height) * (1.0 - steep));
        // A worn verge beside the tarmac; a velodrome's grass is kept right up to the track.
        if !self.on_grounds(x, z) {
            mix([0.47, 0.44, 0.3], (1.0 - smoothstep(4.0, 13.0, road_distance)) * 0.6);
        }
        // The palette is authored in sRGB; vertex colours are linear.
        c.map(|v| v.powf(2.2) as f32)
    }

    /// Open paved ground near a chunk. Bridges deliberately have no mask, so water
    /// under a real deck is still visible.
    fn water_road_footprints(&self, cx: i32, cz: i32) -> Vec<[(f64, f64); 4]> {
        let mut footprints: Vec<_> = self
            .scene
            .roads_in(cx, cz)
            .filter(|s| !s.cap && !s.steel && ((pavement::profiled(s) && (s.casing || !s.kind.marked() || s.lanes == Some(1))) || (s.kind == RoadKind::Tram && self.bridge_approach(s.a).is_some())))
            .map(|s| {
                // Leave a narrow bank along walking paths. Both sides share the
                // same mitred section so the margin is continuous around bends.
                let mut corners = s.corners;
                if s.kind.is_path() {
                    for (p, centre) in corners.iter_mut().zip([s.a, s.a, s.b, s.b]) {
                        let scale = 1.0 + 0.65 / s.half.max(0.1);
                        *p = (centre.0 + (p.0 - centre.0) * scale, centre.1 + (p.1 - centre.1) * scale);
                    }
                }
                corners
            })
            .collect();
        let r = &self.route;
        let x0 = cx as f64 * CHUNK;
        let z0 = cz as f64 * CHUNK;
        let point = |i| (r.x[i], r.z[i]);
        let corners = |i: usize| {
            let (a, b) = (point(i.saturating_sub(1)), point((i + 1).min(r.n - 1)));
            let (dx, dz) = (b.0 - a.0, b.1 - a.1);
            let scale = self.half_width(i) / dx.hypot(dz).max(1e-9);
            let (x, z) = point(i);
            [(x - dz * scale, z + dx * scale), (x + dz * scale, z - dx * scale)]
        };
        for i in 0..r.n - 1 {
            let (a, b) = (point(i), point(i + 1));
            if a.0.max(b.0) < x0 - 20.0 || a.0.min(b.0) > x0 + CHUNK + 20.0 || a.1.max(b.1) < z0 - 20.0 || a.1.min(b.1) > z0 + CHUNK + 20.0 {
                continue;
            }
            let paved = |j| self.field.kinds()[j] == OPEN && self.scene.surfaces.get(j).is_none_or(|s| matches!(s, Surface::Asphalt | Surface::Concrete | Surface::Cobbles));
            if !self.road_follows_map(i) && paved(i) && paved(i + 1) {
                let [a0, a1] = corners(i);
                let [b0, b1] = corners(i + 1);
                footprints.push([a0, a1, b1, b0]);
            }
        }
        for platform in &self.scene.platforms {
            for apron in &platform.approaches {
                if water_clip::overlaps_cell([x0 as f32, 0., z0 as f32], [(x0 + CHUNK) as f32, 0., (z0 + CHUNK) as f32], std::slice::from_ref(apron)) {
                    footprints.push(*apron);
                }
            }
        }
        self.scene.quays.clip_land(cx, cz, &mut footprints);
        footprints
    }

    /// Builds the terrain chunk at chunk coordinates `(cx, cz)`.
    pub fn chunk(&self, cx: i32, cz: i32) -> GridMesh {
        let cell = CHUNK / CELLS as f64;
        let (x0, z0) = (cx as f64 * CHUNK, cz as f64 * CHUNK);
        let scene = &self.scene;
        // Water needs real terrain to lie in: on generated hills a lake would be draped over the slopes.
        let watery = self.field.has_dem() && (scene.water.touches(cx, cz) || self.water_levels.banks.touches(cx, cz));
        // Heights on a grid padded by a margin: one cell so that normals match across chunk
        // seams, and a larger margin for grading at water edges.
        let m = if watery { 3 } else { 1 };
        let pad = CELLS + 1 + 2 * m;
        // Lattice coordinates of the padded grid's corner.
        let (li0, lj0) = (cx * CELLS as i32 - m as i32, cz * CELLS as i32 - m as i32);
        let mut h = vec![0.0f64; pad * pad];
        let mut near = vec![0.0f64; pad * pad];
        let mut open = vec![0.0f64; pad * pad];
        let mut trench = vec![false; pad * pad];
        // Water depth weight starts at 1 and is reduced near roads or cleared outside the water polygon.
        let mut lake = vec![1.0f64; pad * pad];
        // Under a road the ground loses its fine unevenness, or the road would ripple with it.
        let mut roughness = vec![1.0f64; pad * pad];
        // Reuse road grading distances instead of scanning for driveways per vertex.
        let mut frontage = vec![false; pad * pad];
        for strip in scene.roads_in(cx, cz) {
            let reach = strip.half + scenery::CALM_TO;
            let paved = watery && !strip.cap && !strip.casing && (pavement::profiled(strip) || matches!(strip.kind, RoadKind::Service | RoadKind::Minor | RoadKind::Main | RoadKind::Major));
            // Road Ride clips the water mesh at actual pavement edges below.
            // Keep a shallow, stable bank without suppressing a whole cell of river.
            let dry_edge = strip.half + if self.road_ride { cell * 0.35 } else { cell * std::f64::consts::SQRT_2 };
            let shore_edge = dry_edge + cell * 0.5;
            let bounds = if paved { reach.max(shore_edge) } else { reach };
            let span = |a: f64, b: f64, origin: f64| {
                ((((a.min(b) - bounds - origin) / cell).ceil() + m as f64).max(0.0) as usize, ((((a.max(b) + bounds - origin) / cell).floor() + m as f64 + 1.0).max(0.0) as usize).min(pad))
            };
            let ((i0, i1), (j0, j1)) = (span(strip.a.0, strip.b.0, x0), span(strip.a.1, strip.b.1, z0));
            let (dx, dz) = (strip.b.0 - strip.a.0, strip.b.1 - strip.a.1);
            let length_sq = dx * dx + dz * dz;
            for j in j0..j1 {
                for i in i0..i1 {
                    let at = (x0 + (i as f64 - m as f64) * cell, z0 + (j as f64 - m as f64) * cell);
                    let d = scenery::to_segment(at, strip.a, strip.b);
                    let k = j * pad + i;
                    roughness[k] = roughness[k].min(smoothstep(strip.half + scenery::CALM_FROM, reach, d));
                    if self.road_ride && strip.kind == RoadKind::Service && d < strip.half + 12.0 {
                        frontage[k] = true;
                    }
                    if paved {
                        // Stop at the segment ends so approaches do not dry out a bridge span.
                        let along = (at.0 - strip.a.0) * dx + (at.1 - strip.a.1) * dz;
                        if (0.0..=length_sq).contains(&along) {
                            lake[k] = lake[k].min(smoothstep(dry_edge, shore_edge, d));
                        }
                    }
                }
            }
        }
        for j in 0..pad {
            for i in 0..pad {
                let (li, lj) = (li0 + i as i32, lj0 + j as i32);
                let mapped_water = watery && scene.water.get(li, lj);
                // The fine roughness of the ground is left out at the water's edge, or the shoreline would wander with it.
                let shore = watery && (mapped_water || (-1..=1).any(|di| (-1..=1).any(|dj| scene.water.get(li + di, lj + dj))));
                let at = (x0 + (i as f64 - m as f64) * cell, z0 + (j as f64 - m as f64) * cell);
                let k = j * pad + i;
                let p = self.field.probe(at.0, at.1, if shore { 0.0 } else { roughness[k] });
                h[k] = if self.road_ride && !p.trench && !mapped_water && p.road == p.open { self.buildings.graded_ground(at, p.ground) } else { p.ground };
                near[k] = p.road;
                open[k] = p.open;
                trench[k] = p.trench;
                // A road that crosses water without a mapped bridge stays on a causeway.
                if mapped_water && !p.trench {
                    if !self.road_ride || !scene.beside_route(&self.route, at).is_some_and(|kerb| self.road_follows_map(kerb.segment)) {
                        lake[k] = lake[k].min(smoothstep(4.0, 12.0, p.open));
                    }
                    let mut surface = self.water_levels.level_at(at).unwrap_or(p.surface - WATER_DROP);
                    if let Some((deck, weight)) = self.bridge_approach(at) {
                        let clearance = deck - DECK_DEPTH - WATER_DROP;
                        surface -= weight * (surface - clearance).max(0.0);
                    }
                    if lake[k] > 0. {
                        h[k] = h[k].min(surface + WATER_DROP - WATER_DEPTH * lake[k]);
                    }
                } else {
                    lake[k] = 0.0;
                }
            }
        }
        let wet: Vec<bool> = lake.iter().map(|&l| l > 0.0).collect();
        // Let the visible pavement grade shape its shoulders. A visible fallback
        // ribbon still protects its own cross-section.
        let banked: Vec<&scenery::RoadStrip> = scene.roads_in(cx, cz).filter(|s| (s.kind.banked() || s.profile_segment.is_some()) && !s.steel && !s.casing && !s.cap).collect();
        if !banked.is_empty() || !self.ride_pavement.is_empty() {
            for j in 0..pad {
                for i in 0..pad {
                    let k = j * pad + i;
                    if wet[k] || trench[k] {
                        continue;
                    }
                    let at = (x0 + (i as f64 - m as f64) * cell, z0 + (j as f64 - m as f64) * cell);
                    let weight = if self.road_ride {
                        let fallback = ((near[k] - self.route.step * 0.5).max(0.0), surface::MAX_CARRIAGEWAY_WIDTH * 0.5);
                        // A vertex near the end of a mapped road can still feed a triangle
                        // beneath an adjacent fallback interval up to one cell diagonal away.
                        let diagonal = cell * std::f64::consts::SQRT_2;
                        let influence = |distance, half| smoothstep(half + diagonal, half + diagonal + 7.0, distance);
                        let reach = fallback.1 + diagonal + 7.0;
                        let kerb = (fallback.0 < reach).then(|| scene.beside_route_within(&self.route, at, reach + self.route.step * 0.5)).flatten();
                        match kerb {
                            Some(kerb) => {
                                let steps = (reach / self.route.step).ceil() as usize + 1;
                                let from = kerb.segment.saturating_sub(steps);
                                let to = (kerb.segment + steps).min(self.route.n - 2);
                                let mut nearest_gap = (f64::INFINITY, 0.0, 0.0);
                                let mut bank_weight = if self.road_follows_map(kerb.segment) { 1.0 } else { influence(kerb.d, kerb.half) };
                                for j in (from..=to).filter(|&j| !self.road_follows_map(j)) {
                                    let [Some(start), Some(end)] = [self.ride_pavement.get(j).copied().flatten(), self.ride_pavement.get(j + 1).copied().flatten()] else { continue };
                                    let (a, b) = ((self.route.x[j], self.route.z[j]), (self.route.x[j + 1], self.route.z[j + 1]));
                                    let q = scenery::nearest_on_segment(at, a, b);
                                    let distance = (at.0 - q.0).hypot(at.1 - q.1);
                                    let half = self.half_width(j).max(self.half_width(j + 1));
                                    bank_weight = f64::min(bank_weight, influence(distance, half));
                                    if distance < half + diagonal && distance < nearest_gap.0 {
                                        let length = (a.0 - b.0).hypot(a.1 - b.1).max(1e-6);
                                        let t = (a.0 - q.0).hypot(a.1 - q.1) / length;
                                        nearest_gap = (distance, half, start + (end - start) * t - height::SHOULDER_DROP);
                                    }
                                }
                                let (distance, half, grade) = nearest_gap;
                                if distance.is_finite() {
                                    // The fallback ribbon has a slightly higher visual lift
                                    // than mapped asphalt. Leave room for both at a transition.
                                    let fill = height::bank(distance, grade - ROAD_LIFT, h[k], &height::Bank::side(half));
                                    h[k] = h[k].max(fill).min(grade);
                                }
                                bank_weight
                            }
                            None => influence(fallback.0, fallback.1),
                        }
                    } else {
                        smoothstep(18.0, 40.0, near[k])
                    };
                    if weight <= 0.0 {
                        continue;
                    }
                    let nearest = banked
                        .iter()
                        .map(|s| (s, scenery::nearest_on_segment(at, s.a, s.b)))
                        .map(|(s, q)| (s, q, (at.0 - q.0).hypot(at.1 - q.1)))
                        .filter(|(s, _, d)| *d < height::Bank::side(s.half).reach)
                        .min_by(|a, b| a.2.total_cmp(&b.2));
                    if let Some((s, q, d)) = nearest {
                        let level = self.road_top(s, q).map_or_else(|| self.field.probe(q.0, q.1, 0.0).ground, |pavement| pavement - height::SHOULDER_DROP);
                        h[k] += (height::bank(d, level, h[k], &height::Bank::side(s.half)) - h[k]) * weight;
                    }
                }
            }
        }
        if self.road_ride {
            // Fit only dry approach ground. The channel and the bore keep their
            // own levels beneath the structure.
            if !scene.platforms.is_empty() {
                for k in 0..h.len() {
                    if wet[k] || trench[k] {
                        continue;
                    }
                    let at = (x0 + ((k % pad) as f64 - m as f64) * cell, z0 + ((k / pad) as f64 - m as f64) * cell);
                    if let Some((deck, weight)) = self.bridge_approach(at) {
                        if !scene.platforms.iter().any(|p| p.ridden.is_some() && buildings::inside(&p.ring, at.0, at.1)) {
                            h[k] += weight * (deck - height::SHOULDER_DROP - h[k]);
                        }
                    }
                }
            }
            // The piecewise-linear ground can only pierce a paved strip at a grid
            // vertex or where its perimeter meets a grid edge. Lower the incident
            // triangles by their actual excess, preserving the longitudinal grade.
            let mut lower = vec![0.0_f64; h.len()];
            let local = |(x, z): (f64, f64)| ((x - x0) / cell + m as f64, (z - z0) / cell + m as f64);
            for strip in banked.iter().filter(|s| pavement::profiled(s) || s.kind == RoadKind::Tram) {
                let mut check = |(fx, fz): (f64, f64)| {
                    if fx < 0.0 || fz < 0.0 || fx >= (pad - 1) as f64 || fz >= (pad - 1) as f64 {
                        return;
                    }
                    let at = (x0 + (fx - m as f64) * cell, z0 + (fz - m as f64) * cell);
                    let Some(y) = self.road_top(strip, at) else { return };
                    let excess = on_mesh(&h, pad, fx, fz) - y + height::SHOULDER_DROP;
                    if excess <= 0.0 {
                        return;
                    }
                    let k = fz as usize * pad + fx as usize;
                    let (u, v) = (fx.fract(), fz.fract());
                    let corners = if u + v <= 1.0 { [(k, 1.0 - u - v), (k + 1, u), (k + pad, v)] } else { [(k + pad + 1, u + v - 1.0), (k + 1, 1.0 - v), (k + pad, 1.0 - u)] };
                    // The weighted corrections sum to the excess at the contact
                    // point. A distant corner with negligible weight barely moves.
                    let scale = excess / corners.iter().map(|(_, weight)| weight * weight).sum::<f64>();
                    for (index, weight) in corners {
                        lower[index] = lower[index].max(weight * scale);
                    }
                };
                let corners = strip.corners.map(local);
                let span = |values: [f64; 4]| {
                    let lo = values.into_iter().fold(f64::INFINITY, f64::min).ceil() as i32;
                    let hi = values.into_iter().fold(f64::NEG_INFINITY, f64::max).floor() as i32;
                    lo.max(0)..=hi.min(pad as i32 - 1)
                };
                for z in span(corners.map(|p| p.1)) {
                    for x in span(corners.map(|p| p.0)) {
                        let at = (x as f64, z as f64);
                        if pavement::contains(&corners, at) {
                            check(at);
                        }
                    }
                }
                for i in 0..4 {
                    let ((x, z), (end_x, end_z)) = (corners[i], corners[(i + 1) % 4]);
                    check((x, z));
                    for (a, b) in [(x, end_x), (z, end_z), (x + z, end_x + end_z)] {
                        for line in (a.min(b).floor() as i32 + 1)..(a.max(b).ceil() as i32) {
                            let t = (line as f64 - a) / (b - a);
                            check((x + t * (end_x - x), z + t * (end_z - z)));
                        }
                    }
                }
            }
            for (k, amount) in lower.into_iter().enumerate() {
                h[k] -= amount;
            }
        }
        // A narrow river can pass between every lattice point. Cut a bed
        // under its axis after shoulder grading, without moving a ford or
        // cutting through a dry crossing. Use global coordinates at seams.
        if self.field.has_dem() {
            for j in 0..pad {
                for i in 0..pad {
                    let k = j * pad + i;
                    if wet[k] || trench[k] || open[k] < 4. {
                        continue;
                    }
                    let at = (x0 + (i as f64 - m as f64) * cell, z0 + (j as f64 - m as f64) * cell);
                    if let Some(y) = self.water_levels.channel_at(at, cell * 0.75) {
                        if !scene.fords.iter().any(|&f| (self.route.x[f] - at.0).hypot(self.route.z[f] - at.1) < FORD_STREAM_M) && self.profiled_pavement_at(at).is_none() {
                            h[k] = h[k].min(y - 0.15);
                        }
                    }
                }
            }
        }
        scene.quays.grade(cx, cz, m, pad, &mut h, &trench);
        let row = CELLS + 1;
        let mut mesh = GridMesh {
            positions: Vec::with_capacity(row * row * 3),
            normals: Vec::with_capacity(row * row * 3),
            colors: Vec::with_capacity(row * row * 3),
            buildings: self.buildings.mesh_on(cx, cz, |(x, z)| {
                let (fx, fz) = ((x - x0) / cell + m as f64, (z - z0) / cell + m as f64);
                (self.road_ride && fx >= 0.0 && fz >= 0.0 && fx < (pad - 1) as f64 && fz < (pad - 1) as f64).then(|| on_mesh(&h, pad, fx, fz))
            }),
            ..Default::default()
        };
        for j in 0..row {
            for i in 0..row {
                let p = (j + m) * pad + (i + m);
                let (x, z) = (x0 + i as f64 * cell, z0 + j as f64 * cell);
                let nx = h[p - 1] - h[p + 1];
                let nz = h[p - pad] - h[p + pad];
                let len = (nx * nx + 4.0 * cell * cell + nz * nz).sqrt();
                let ny = 2.0 * cell / len;
                let cover = if wet[p] {
                    Some((BED, 0.8))
                } else if scene.forest.get(li0 + (m + i) as i32, lj0 + (m + j) as i32) {
                    Some((FOREST_FLOOR, 0.7))
                } else {
                    self.yard_cover(x, z, frontage[p])
                };
                mesh.positions.extend_from_slice(&[x as f32, h[p] as f32, z as f32]);
                mesh.normals.extend_from_slice(&[(nx / len) as f32, ny as f32, (nz / len) as f32]);
                mesh.colors.extend_from_slice(&self.shade(x, z, h[p], ny, near[p], cover));
            }
        }

        let strips = scene.strips.get(&(cx, cz)).filter(|_| self.field.has_dem());
        let banks = &self.water_levels.banks;
        let has_banks = banks.touches(cx, cz);
        let paved = if self.road_ride && (strips.is_some() || has_banks) { self.water_road_footprints(cx, cz) } else { Vec::new() };
        // The terrain mask only shapes the bed. The surface ends exactly at
        // surveyed banks, including channels narrower than a terrain cell.
        if has_banks {
            let (deep, shallow) = (linear(WATER), linear(SHALLOWS));
            for j in 0..CELLS {
                for i in 0..CELLS {
                    let k = (j + m) * pad + i + m;
                    let corners = [k, k + 1, k + pad, k + pad + 1];
                    if corners.iter().any(|&v| trench[v]) || (!self.road_ride && !corners.iter().any(|&v| wet[v])) {
                        continue;
                    }
                    let colour = if corners.iter().all(|&v| wet[v]) { deep } else { shallow };
                    let mut emit = |triangle: [[f32; 3]; 3]| {
                        for p in triangle {
                            mesh.water.extend_from_slice(&p);
                            mesh.water_colors.extend_from_slice(&colour);
                        }
                    };
                    let (x, z) = (cx * CELLS as i32 + i as i32, cz * CELLS as i32 + j as i32);
                    let height = |area, at| {
                        let mut y = self.water_levels.level_for(area, at)?;
                        if let Some((deck, weight)) = self.bridge_approach(at) {
                            y -= weight * (y - (deck - DECK_DEPTH - WATER_DROP)).max(0.);
                        }
                        Some(y)
                    };
                    banks.cell(x, z, height, |triangle| {
                        if paved.is_empty() {
                            emit(triangle);
                        } else {
                            for t in water_clip::outside_roads(triangle, &paved) {
                                emit(t);
                            }
                        }
                    });
                }
            }
        }
        // Rivers and streams mapped as lines: ribbons laid on the terrain mesh.
        if let Some(strips) = strips {
            let colour = linear(WATER);
            for s in strips {
                let mid = ((s.a.0 + s.b.0) / 2.0, (s.a.1 + s.b.1) / 2.0);
                let k = (((mid.1 - z0) / cell).round() as usize + m).min(pad - 1) * pad + (((mid.0 - x0) / cell).round() as usize + m).min(pad - 1);
                // Near a ford, the stream comes down to the ford's water level and runs on across
                // the trail, over its dipped bed and under its surface either side.
                let ford = self.scene.fords.iter().copied().find(|&f| (self.route.x[f] - mid.0).hypot(self.route.z[f] - mid.1) < FORD_STREAM_M);
                let cap = ford.map_or(f64::INFINITY, |f| self.ford_level(f));
                // Do not widen a surveyed river by laying an estimated ribbon over it.
                let river = s.half >= 3.5;
                if (ford.is_none() && banks.contains(mid)) || trench[k] || (!self.road_ride && open[k] < 7.0 && ford.is_none()) {
                    continue;
                }
                let corner = |p: (f64, f64), n: (f64, f64), side: f64| {
                    let (x, z) = (p.0 + n.0 * s.half * side, p.1 + n.1 * s.half * side);
                    let (u, v) = ((x - x0) / cell + m as f64, (z - z0) / cell + m as f64);
                    let ground = on_mesh(&h, pad, u, v);
                    let y = if river && ford.is_none() { self.water_levels.level_at(p).unwrap_or(ground + 0.3) } else { ground + 0.3 };
                    let y = if let Some((deck, weight)) = self.bridge_approach((x, z)) { y - weight * (y - (deck - DECK_DEPTH - WATER_DROP)).max(0.0) } else { y };
                    [x as f32, y.min(cap) as f32, z as f32]
                };
                let (a0, a1, b0, b1) = (corner(s.a, s.na, -1.0), corner(s.a, s.na, 1.0), corner(s.b, s.nb, -1.0), corner(s.b, s.nb, 1.0));
                // Wound to face upward, like the lake sheets.
                for triangle in [[a0, b0, a1], [b0, b1, a1]] {
                    let pieces = if ford.is_none() { banks.outside_banks(triangle) } else { vec![triangle] };
                    for piece in pieces {
                        if ford.is_none() && !paved.is_empty() {
                            for p in water_clip::outside_roads(piece, &paved).into_iter().flatten() {
                                mesh.water.extend_from_slice(&p);
                                mesh.water_colors.extend_from_slice(&colour);
                            }
                        } else {
                            for p in piece {
                                mesh.water.extend_from_slice(&p);
                                mesh.water_colors.extend_from_slice(&colour);
                            }
                        }
                    }
                }
            }
        }

        // The rest of the road network.
        let beside_route = |p: (f64, f64)| {
            let mut kerb = scene.beside_route(&self.route, p)?;
            if self.road_follows_map(kerb.segment) {
                return None;
            }
            kerb.level += self.rider_lift(kerb.segment) * (1.0 - kerb.progress) + self.rider_lift(kerb.segment + 1) * kerb.progress;
            Some(kerb)
        };
        let profile = |s: &scenery::RoadStrip, p| self.road_top(s, p);
        let covered_edge = |s: &scenery::RoadStrip, p| scene.paving.contains(p) || self.covered_road_edge(s, p) || (s.kind.is_path() && scene.quays.covers_verge(p));
        let ground = roads::Ground {
            x0,
            z0,
            cell,
            m,
            pad,
            h: &h,
            normals: &mesh.normals,
            wet: &wet,
            trench: &trench,
            route: &beside_route,
            left_traffic: self.left_traffic,
            rider_near: &|p| {
                scene.beside_route(&self.route, p).is_some_and(|k| {
                    let offset = self.rider_offset(k.segment) * (1.0 - k.progress) + self.rider_offset(k.segment + 1) * k.progress;
                    (p.0 - k.foot.0 + offset * k.heading.1).hypot(p.1 - k.foot.1 - offset * k.heading.0) < 1.6
                })
            },
            road_ride: self.road_ride,
            profile: &profile,
            on_apron: &|at| scene.at_tram_merge(at),
            verge_limit: &|s, a, b| self.verge_limit(s, a, b),
            covered_edge: &covered_edge,
        };
        let mut laid = TriMesh::default();
        scene.stairs.draw((cx, cz), &ground, &mut mesh.buildings);
        scene.paving.draw(self, (cx, cz), &ground, &mut laid, &mut mesh.buildings);
        ground.lay_network(&mut laid, scene.roads_in(cx, cz), &scene.marked_crossings, &scene.road_marks);
        // The narrow soil band is solid ground. Keep it in the depth-writing
        // geometry so it cannot paint over crossings or adjacent road markings.
        if self.road_ride {
            self.verge_surface(cx, cz, &mut mesh.buildings);
        }
        mesh.roads = laid;

        let streams = scene.strips.get(&(cx, cz)).map_or(&[][..], |v| v);
        let ways = scene.roads_in(cx, cz);
        // Where a tree would stand: `None` if the spot is on the road, in water, in a house, on a cliff or above the tree line.
        let object_ground = |(tx, tz): (f64, f64), surveyed: bool| -> Option<f64> {
            let (fx, fz) = ((tx - x0) / cell + m as f64, (tz - z0) / cell + m as f64);
            let k = (fz as usize).min(pad - 2) * pad + (fx as usize).min(pad - 2);
            let corners = [k, k + 1, k + pad, k + pad + 1];
            if scene.paving.contains((tx, tz)) || corners.iter().any(|&c| wet[c]) || streams.iter().any(|s| scenery::to_segment((tx, tz), s.a, s.b) < s.half + 1.5) {
                return None;
            }
            // Mapped positions were checked against precise road edges during indexing.
            if !surveyed
                && (scene.water.at(tx, tz)
                    || scene.near_gate(tx, tz, 2.)
                    || scene.objects.near((tx, tz), 3.5)
                    || ways.clone().any(|s| !s.steel && scenery::to_segment((tx, tz), s.a, s.b) < s.half + 1.6))
            {
                return None;
            }
            // Over a tunnel the mesh is the floor of its trench; the trees belong on the land above.
            let (ty, d) = if corners.iter().any(|&c| trench[c]) { self.field.surface(tx, tz) } else { (on_mesh(&h, pad, fx, fz), on_mesh(&near, pad, fx, fz)) };
            let drop = corners.iter().map(|&c| h[c]).fold(f64::MIN, f64::max) - corners.iter().map(|&c| h[c]).fold(f64::MAX, f64::min);
            // The broad off-road exclusion for procedural scatter otherwise
            // clears a nine-metre strip on both sides of a two-metre park path.
            let clear = d >= 9.0
                || (self.road_ride
                    && d >= 3.5
                    && (scene.forest.at(tx, tz) || scene.grass.at(tx, tz))
                    && scene.beside_route(&self.route, (tx, tz)).is_some_and(|k| k.d > k.half + 2.0 && (k.half <= 1.8 || scene.grass.at(tx, tz))));
            ((surveyed || (clear && ty <= self.tree_line)) && (drop <= 8.0 || corners.iter().any(|&c| trench[c])) && !self.buildings.covers(tx, tz) && !self.on_grounds(tx, tz)).then_some(ty)
        };
        let mapped = scene.covers(&self.route, x0 + CHUNK / 2.0, z0 + CHUNK / 2.0);

        let climate = trees::Climate { lat: self.route.lat0.abs(), tree_line: self.tree_line };
        let mut planted: Vec<(u8, [f32; TREE_FLOATS])> = Vec::new();
        scene.utilities.draw((cx, cz), |(x, z)| on_mesh(&h, pad, (x - x0) / cell + m as f64, (z - z0) / cell + m as f64), &mut mesh.buildings);
        scene.objects.render((cx, cz), |p| object_ground(p, true), &mut mesh.buildings, &mut planted);
        let plant = |tx, tz| object_ground((tx, tz), false);
        // `seed` makes each tree's random numbers; `wood` says whether it stands among others.
        let mut grow = |tx: f64, tz: f64, ty: f64, wood: bool, seed: (i32, i32)| {
            let r = |salt: i32| hash2(seed.0.wrapping_mul(31).wrapping_add(salt), seed.1.wrapping_mul(17).wrapping_sub(salt.wrapping_mul(7)));
            // Wooded parks share the existing forest budget. Replace a few
            // procedural canopy slots with low shrubs, leaving surveyed trees alone.
            let understory = self.road_ride && wood && scene.park.at(tx, tz) && r(6) < 0.18;
            let kind = if understory { BUSH } else { climate.kind_at((tx, tz), ty, wood, r(1), r(2)) };
            let width = 0.75 + r(3) * 0.55;
            let tall = if understory { 0.38 + r(4) * 0.34 } else { width * (0.88 + r(4) * 0.3) };
            let shade = 0.82 + r(5) * 0.36;
            planted.push((kind, [tx as f32, (ty - 0.2) as f32, tz as f32, (r(7) * std::f64::consts::TAU) as f32, width as f32, tall as f32, kind as f32, shade as f32]));
        };

        // Field boundaries: the mapped ones, and made-up ones in open country near the route,
        // away from the mapped ones. They are drawn with the buildings, in plain colours.
        let countryside = fields::Countryside::new(self.route.lat0, self.route.lon0, self.tree_line);
        let centre = (x0 + CHUNK / 2.0, z0 + CHUNK / 2.0);
        let farmed = (0..self.route.n).step_by(((20.0 / self.route.step) as usize).max(1)).any(|i| (self.route.x[i] - centre.0).hypot(self.route.z[i] - centre.1) < FIELDS_REACH);
        // Whether a piece from `p` to `q` can stand: not on a road, the route or water, nor in a house;
        // made-up ones not in a wood, on a cliff or near a town either.
        let clear = |p: (f64, f64), q: (f64, f64), made_up: bool| -> bool {
            let mid = ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
            let (fx, fz) = ((mid.0 - x0) / cell + m as f64, (mid.1 - z0) / cell + m as f64);
            let k = (fz.max(0.0) as usize).min(pad - 2) * pad + (fx.max(0.0) as usize).min(pad - 2);
            let corners = [k, k + 1, k + pad, k + pad + 1];
            // In hedge country the lanes' own banks stand in for the hedges mapped right beside them.
            let banked = countryside.lanes_banked();
            if corners.iter().any(|&c| wet[c] || trench[c])
                || on_mesh(&near, pad, fx, fz)
                    < if made_up {
                        16.0
                    } else if banked {
                        9.0
                    } else {
                        6.0
                    }
            {
                return false;
            }
            let margin = |s: &scenery::RoadStrip| {
                if made_up {
                    2.5
                } else if banked && matches!(s.kind, scenery::RoadKind::Minor | scenery::RoadKind::Track) {
                    3.0
                } else {
                    0.8
                }
            };
            if ways.clone().any(|s| [p, mid, q].iter().any(|&e| scenery::to_segment(e, s.a, s.b) < s.half + margin(s))) || streams.iter().any(|s| scenery::to_segment(mid, s.a, s.b) < s.half + 1.0) {
                return false;
            }
            if self.buildings.covers(mid.0, mid.1) || self.on_grounds(mid.0, mid.1) {
                return false;
            }
            let drop = corners.iter().map(|&c| h[c]).fold(f64::MIN, f64::max) - corners.iter().map(|&c| h[c]).fold(f64::MAX, f64::min);
            !made_up || !(scene.forest.at(mid.0, mid.1) || drop > 6.0 || self.buildings.near(mid.0, mid.1, 15.0) || scene.near_mapped_boundary(mid.0, mid.1))
        };
        let ground_at = |p: &(f64, f64)| on_mesh(&h, pad, (p.0 - x0) / cell + m as f64, (p.1 - z0) / cell + m as f64);
        for (n, run) in scene.boundaries.get(&(cx, cz)).into_iter().flatten().enumerate() {
            for points in fields::runs(&run.points, |p, q| clear(p, q, false)) {
                let ys: Vec<f64> = points.iter().map(ground_at).collect();
                let (x, z) = points[points.len() / 2];
                let residential = self.road_ride && (scene.residential.at(x, z) || scene.allotments.at(x, z) || self.buildings.near_home(x, z, 25.));
                let seed = cx.wrapping_mul(7919) ^ cz.wrapping_mul(104_729) ^ n as i32;
                run.draw(&mut mesh.buildings, &points, &ys, seed, countryside.warm(), residential);
            }
        }
        if farmed {
            let hedgerow_trees = matches!(countryside.region, fields::Region::Hedgerows | fields::Region::Bocage);
            for edge in countryside.edges(cx, cz) {
                let Some(kind) = countryside.kind(self.field.surroundings(edge.middle.0, edge.middle.1), edge.roll) else { continue };
                let seed = ((edge.middle.0 * 3.0) as i32).wrapping_mul(92_821) ^ (edge.middle.1 * 3.0) as i32;
                for points in fields::runs(&edge.points, |p, q| clear(p, q, true)) {
                    let ys: Vec<f64> = points.iter().map(ground_at).collect();
                    fields::draw(&mut mesh.buildings, kind, &points, &ys, seed, countryside.warm());
                    // Now and then a tree grows out of a hedge.
                    if kind == fields::Boundary::Hedge && hedgerow_trees {
                        for (k, p) in points.iter().enumerate() {
                            let spot = ((p.0 * 4.0) as i32, (p.1 * 4.0) as i32);
                            if hash2(spot.0.wrapping_mul(13) ^ seed, spot.1) < HEDGEROW_TREES {
                                if let Some(ty) = plant(p.0, p.1) {
                                    grow(p.0, p.1, ty, false, (spot.0.wrapping_add(k as i32), spot.1));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Holloways: in hedge country, narrow lanes run between high hedge banks, the route
        // (just behind its barriers) and the side lanes alike. Gaps where another road, a
        // stream or a house meets the lane, and now and then for a gateway.
        if farmed && countryside.lanes_banked() {
            let chunk_of = |p: (f64, f64), q: (f64, f64)| ((((p.0 + q.0) / 2.0) / CHUNK).floor() as i32, (((p.1 + q.1) / 2.0) / CHUNK).floor() as i32);
            let bank_clear = |p: (f64, f64), q: (f64, f64), lane: Option<&scenery::RoadStrip>| -> bool {
                let mid = ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
                let (fx, fz) = ((mid.0 - x0) / cell + m as f64, (mid.1 - z0) / cell + m as f64);
                let k = (fz.max(0.0) as usize).min(pad - 2) * pad + (fx.max(0.0) as usize).min(pad - 2);
                if [k, k + 1, k + pad, k + pad + 1].iter().any(|&c| wet[c] || trench[c]) || self.field.surroundings(mid.0, mid.1) > HOLLOWAY_TOP {
                    return false;
                }
                if lane.is_some() && on_mesh(&near, pad, fx, fz) < 12.0 {
                    return false;
                }
                let other = |s: &scenery::RoadStrip| lane.is_none_or(|l| !std::ptr::eq(l, s));
                !(ways.clone().any(|s| other(s) && [p, mid, q].iter().any(|&e| scenery::to_segment(e, s.a, s.b) < s.half + 1.0))
                    || streams.iter().any(|s| scenery::to_segment(mid, s.a, s.b) < s.half + 1.0)
                    || self.buildings.near(mid.0, mid.1, 4.0)
                    || scene.forest.at(mid.0, mid.1))
            };
            let gateway = |p: (f64, f64)| hash2((p.0 * 2.0) as i32, (p.1 * 2.0) as i32) < GATEWAYS;
            let mut bank = |points: &[(f64, f64)], seed: i32| {
                let ys: Vec<f64> = points.iter().map(ground_at).collect();
                fields::draw(&mut mesh.buildings, fields::Boundary::HedgeBank, points, &ys, seed, false);
            };
            // Along the route, where it is a narrow lane on open ground.
            let r = &self.route;
            let lane = |i: usize| self.half_width(i) * 2.0 <= HOLLOWAY_WIDTH && scene.kinds.get(i).is_none_or(|&k| k == OPEN);
            for side in [-1.0f64, 1.0] {
                let beside = |i: usize| {
                    let (a, b) = (i.saturating_sub(1), (i + 1).min(r.n - 1));
                    let (tx, tz) = (r.x[b] - r.x[a], r.z[b] - r.z[a]);
                    let len = tx.hypot(tz).max(1e-9);
                    let off = side * (self.half_width(i) + ROUTE_BANK_OFFSET);
                    (r.x[i] + tz / len * off, r.z[i] - tx / len * off)
                };
                let mut run: Vec<(f64, f64)> = Vec::new();
                let mut last = usize::MAX;
                for i in 0..r.n.saturating_sub(1) {
                    let near_chunk = (r.x[i] - centre.0).abs() < CHUNK && (r.z[i] - centre.1).abs() < CHUNK;
                    if !near_chunk || !lane(i) || !lane(i + 1) {
                        continue;
                    }
                    let (p, q) = (beside(i), beside(i + 1));
                    // Inside a bend tighter than the offset, the bank would fold back on itself.
                    let forward = (q.0 - p.0) * (r.x[i + 1] - r.x[i]) + (q.1 - p.1) * (r.z[i + 1] - r.z[i]) > 0.0;
                    if !forward || chunk_of(p, q) != (cx, cz) || gateway(p) || !bank_clear(p, q, None) {
                        continue;
                    }
                    if last.wrapping_add(1) != i && run.len() >= 2 {
                        bank(&run, i as i32 * 2 + side as i32);
                        run.clear();
                    }
                    if run.is_empty() || last.wrapping_add(1) != i {
                        run = vec![p];
                    }
                    run.push(q);
                    last = i;
                }
                if run.len() >= 2 {
                    bank(&run, last as i32 * 2 + side as i32);
                }
            }
            // Along the minor roads and tracks around it.
            for s in ways.clone().filter(|s| matches!(s.kind, scenery::RoadKind::Minor | scenery::RoadKind::Track) && !s.steel && !s.casing && !s.cap) {
                let len = (s.b.0 - s.a.0).hypot(s.b.1 - s.a.1).max(1e-9);
                let n = ((s.a.1 - s.b.1) / len, (s.b.0 - s.a.0) / len);
                for side in [-1.0f64, 1.0] {
                    let off = side * (s.half + SIDE_BANK_OFFSET);
                    // In pieces, as a strip can be long: each piece is then near enough its own chunk to stand on its ground.
                    let pieces = (len / fields::PIECE).ceil().max(1.0) as usize;
                    let line: Vec<(f64, f64)> = (0..=pieces)
                        .map(|k| {
                            let t = k as f64 / pieces as f64;
                            (s.a.0 + (s.b.0 - s.a.0) * t + n.0 * off, s.a.1 + (s.b.1 - s.a.1) * t + n.1 * off)
                        })
                        .collect();
                    for run in fields::runs(&line, |p, q| chunk_of(p, q) == (cx, cz) && !gateway(p) && bank_clear(p, q, Some(s))) {
                        bank(&run, (run[0].0 * 3.0) as i32 ^ (run[0].1 * 7.0) as i32);
                    }
                }
            }
        }

        // Mapped forest: most of a lattice of 5 m squares, each tree somewhere in its square.
        if scene.forest.touches(cx, cz) {
            for j in 0..CELLS as i32 {
                for i in 0..CELLS as i32 {
                    let (li, lj) = (li0 + m as i32 + i, lj0 + m as i32 + j);
                    if !scene.forest.get(li, lj) {
                        continue;
                    }
                    for q in 0..4 {
                        let (si, sj) = (li.wrapping_mul(2) + q % 2, lj.wrapping_mul(2) + q / 2);
                        if hash2(si.wrapping_mul(3), sj.wrapping_mul(5)) > FOREST_DENSITY {
                            continue;
                        }
                        let tx = x0 + (i as f64 + ((q % 2) as f64 + hash2(si, sj.wrapping_mul(7))) / 2.0) * cell;
                        let tz = z0 + (j as f64 + ((q / 2) as f64 + hash2(si.wrapping_mul(11), sj)) / 2.0) * cell;
                        let Some(ty) = plant(tx, tz) else { continue };
                        grow(tx, tz, ty, true, (si, sj));
                    }
                }
            }
        }

        // Elsewhere: deterministic per chunk, clustered into woods by a low-frequency mask.
        // Where the map says what is forest and what is not, only a scattering is kept.
        for k in 0..TREES_PER_CHUNK {
            if mapped && k % 4 != 0 {
                continue;
            }
            let tx = x0 + hash2(cx.wrapping_mul(131).wrapping_add(k), cz.wrapping_mul(17).wrapping_sub(k)) * CHUNK;
            let tz = z0 + hash2(cx.wrapping_mul(29).wrapping_sub(k), cz.wrapping_mul(113).wrapping_add(k * 7)) * CHUNK;
            let wood = fbm(tx / 260.0 + 9.0, tz / 260.0 - 4.0);
            if wood < -0.05 + hash2(k, cx.wrapping_add(cz)) * 0.25 || scene.forest.at(tx, tz) || (self.road_ride && vegetation::managed(scene, (cx, cz), (tx, tz))) {
                continue;
            }
            let Some(ty) = plant(tx, tz) else { continue };
            grow(tx, tz, ty, !mapped, (cx.wrapping_mul(4099).wrapping_add(k), cz.wrapping_mul(8191).wrapping_sub(k)));
        }
        if self.road_ride {
            vegetation::fill(scene, (cx, cz), plant, &mut planted);
            vegetation::gardens::fill(scene, &self.buildings, (cx, cz), climate, plant, &mut planted);
            let front_fences = front_fences::draw(self, (cx, cz), &planted, &mut mesh.buildings, plant);
            let yard_objects = yard_objects::draw(self, (cx, cz), &planted, &mut mesh.buildings, plant, &front_fences);
            let verge_ground = |x: f64, z: f64| {
                if front_fences.iter().any(|f| f.near((x, z), 1.5)) || yard_objects.iter().any(|&((u, v), radius)| (x - u).hypot(z - v) < radius + 1.5) {
                    return None;
                }
                plant(x, z)
            };
            vegetation::gardens::shelter(scene, &self.buildings, (cx, cz), climate, verge_ground, &mut planted);
            // Grass uses precise edge clearance rather than the nine-metre tree setback.
            vegetation::grass::draw(self, (cx, cz), &mut mesh.buildings, |p| {
                if front_fences.iter().any(|f| f.near(p, 0.55)) || yard_objects.iter().any(|&((x, z), radius)| (p.0 - x).hypot(p.1 - z) < radius + 0.55) {
                    return None;
                }
                object_ground(p, true)
            });
        }
        planted.sort_by_key(|t| t.0);
        mesh.trees = planted.iter().flat_map(|t| t.1).collect();
        mesh
    }

    /// The distant landscape: one coarse sheet several kilometres wide centred on
    /// `(cx, cz)`. It is pushed down under the detailed chunks so the two never
    /// fight, leaving it visible only beyond them — as the mountains on the horizon.
    pub fn far(&self, cx: f64, cz: f64) -> GridMesh {
        let row = FAR_CELLS + 1;
        let half = FAR_CELLS as f64 / 2.0 * FAR_CELL;
        let at = |i: usize, j: usize| (cx - half + i as f64 * FAR_CELL, cz - half + j as f64 * FAR_CELL);
        let mut h = vec![0.0f64; row * row];
        for j in 0..row {
            for i in 0..row {
                let (x, z) = at(i, j);
                h[j * row + i] = self.field.surroundings(x, z);
            }
        }
        let mut mesh = GridMesh {
            positions: Vec::with_capacity(row * row * 3),
            normals: Vec::with_capacity(row * row * 3),
            colors: Vec::with_capacity(row * row * 3),
            trees: Vec::new(),
            buildings: BuildingMesh::default(),
            ..Default::default()
        };
        for j in 0..row {
            for i in 0..row {
                let (x, z) = at(i, j);
                let nx = h[j * row + i.saturating_sub(1)] - h[j * row + (i + 1).min(row - 1)];
                let nz = h[j.saturating_sub(1) * row + i] - h[(j + 1).min(row - 1) * row + i];
                let len = (nx * nx + 4.0 * FAR_CELL * FAR_CELL + nz * nz).sqrt();
                let ny = 2.0 * FAR_CELL / len;
                let height = h[j * row + i];
                let sink = 1.0 - smoothstep(FAR_INNER - 160.0, FAR_INNER, (x - cx).hypot(z - cz));
                mesh.positions.extend_from_slice(&[x as f32, (height - 4.0 - sink * 60.0) as f32, z as f32]);
                mesh.normals.extend_from_slice(&[(nx / len) as f32, ny as f32, (nz / len) as f32]);
                mesh.colors.extend_from_slice(&self.shade(x, z, height, ny, BLEND, None));
            }
        }
        mesh
    }

    /// The road ribbon along the whole route.
    /// Half the route's road width at sample `i`: the road is as wide as the mapped one.
    pub fn half_width(&self, i: usize) -> f64 {
        self.scene.widths.get(i).copied().unwrap_or(ROAD_WIDTH) / 2.0
    }

    pub fn road(&self) -> RoadMesh {
        // A log bridge's deck: planks, and a timber edge a little below them.
        const PLANKS: [f64; 6] = [-0.3, -0.1, 0.0, 0.0, -0.1, -0.3];
        let r = &self.route;
        let n = r.n;
        let drops = [-0.9 - WALL_DEPTH, -0.9, 0.0, 0.0, -0.9, -0.9 - WALL_DEPTH];
        // A bridge deck has a kerb and a slab edge in place of an embankment and retaining wall.
        let deck = [-DECK_DEPTH, -0.25, 0.0, 0.0, -0.25, -DECK_DEPTH];
        let kinds = self.field.kinds();
        // Texture columns: gravel shoulder on the outer 20/256ths, tarmac between.
        let us = [0.0f32, 0.0, 20.0 / 256.0, 236.0 / 256.0, 1.0, 1.0];
        let venue = self.venue.as_ref();
        let looks = (0..n)
            .map(|i| match self.scene.surfaces.get(i) {
                _ if self.road_follows_map(i) => ROAD_ON_MAP,
                Some(Surface::Asphalt) if self.road_ride && self.scene.at_tram_merge((r.x[i], r.z[i])) => PLAIN_ASPHALT,
                _ if venue.is_some() => TRACK,
                _ if self.timber(i) => TIMBER,
                // Stones under the water, from a sample before the crossing to one after.
                _ if self.scene.fords.iter().any(|&f| f.abs_diff(i) <= 1) => FORD,
                Some(Surface::Dirt) if self.scene.trails.get(i).is_some_and(Option::is_some) && self.half_width(i) * 2.0 < SINGLETRACK_WIDTH => SINGLETRACK,
                Some(Surface::Asphalt) if !self.scene.marked.get(i).copied().unwrap_or(true) => {
                    if self.road_ride {
                        PLAIN_ASPHALT
                    } else {
                        UNMARKED
                    }
                }
                Some(s) => *s as u8,
                None => 0,
            })
            .collect::<Vec<_>>();
        // A closed loop gets one more section, a copy of the first, so the road runs on across the line.
        let sections = n + usize::from(r.closed);
        let looks = (0..sections).map(|j| looks[j % n]).collect();
        let mut mesh = RoadMesh { positions: Vec::with_capacity(sections * ROAD_SECTION * 3), uvs: Vec::with_capacity(sections * ROAD_SECTION * 2), looks };
        for j in 0..sections {
            let i = j % n;
            let (a, b) = (i.saturating_sub(1), (i + 1).min(n - 1));
            let (mut tx, mut tz) = (r.x[b] - r.x[a], r.z[b] - r.z[a]);
            let len = tx.hypot(tz).max(1e-9);
            tx /= len;
            tz /= len;
            // Signed curvature (1/m), positive when the bend's centre is on the +offset side.
            // On the inside of a hairpin tighter than the road is wide, the edge would
            // cross over itself, so it is pulled in to just short of the bend's centre.
            let curvature = if i > 0 && i + 1 < n { ((r.x[i + 1] - 2.0 * r.x[i] + r.x[i - 1]) * tz - (r.z[i + 1] - 2.0 * r.z[i] + r.z[i - 1]) * tx) / (r.step * r.step) } else { 0.0 };
            let inside = if curvature.abs() > 1e-6 { 0.8 / curvature.abs() } else { f64::INFINITY };
            // A log bridge is barely wider than the trail: planks on a thin timber edge. The slim
            // section carries on a sample past each end, so the embankment narrows over firm ground.
            let slim = self.timber(i) || self.timber(i.saturating_sub(1)) || self.timber((i + 1).min(n - 1));
            let edge = self.half_width(i);
            let (foot, beyond) = if slim {
                (edge + 0.3, 0.05)
            } else if self.road_ride && (kinds[i] == OPEN || (kinds[i] == BRIDGE && self.scene.common_deck(i))) {
                // The surround already provides a verge. A second shoulder overlaps side roads.
                (edge, 0.0)
            } else {
                (edge + 2.6, 0.4)
            };
            let mut offsets = [-foot - beyond, -foot, -edge, edge, foot, foot + beyond];
            // A velodrome's grass bank falls away from the raised outside edge as steeply as it
            // rises; on the inside the infield meets the track almost at once.
            if let Some(v) = venue {
                let outside = edge + 0.6 + 1.0 * self.surface_lift(i, -v.inside() * edge);
                let inside = edge + 0.8;
                let (minus, plus) = if v.inside() > 0.0 { (outside, inside) } else { (inside, outside) };
                offsets = [-minus - 0.4, -minus, -edge, edge, plus, plus + 0.4];
            }
            let mirrored = venue.is_some_and(|v| v.clockwise);
            for k in 0..ROAD_SECTION {
                let offset = if offsets[k] * curvature > 0.0 { offsets[k].signum() * offsets[k].abs().min(inside) } else { offsets[k] };
                // A berm raises the outside edge of the riding surface; the embankment falls from it.
                let berm = if k == 2 || k == 3 { self.surface_lift(i, offset) } else { 0.0 };
                mesh.positions.extend_from_slice(&[
                    (r.x[i] + tz * offset) as f32,
                    (r.ele[i] as f64
                        + self.rider_lift(i)
                        + ROAD_LIFT
                        + berm
                        + if slim {
                            PLANKS[k]
                        } else if kinds[i] == BRIDGE {
                            deck[k]
                        } else {
                            drops[k]
                        }) as f32,
                    (r.z[i] - tx * offset) as f32,
                ]);
                mesh.uvs.extend_from_slice(&[if mirrored { 1.0 - us[k] } else { us[k] }, (j as f64 * r.step / 12.0) as f32]);
            }
        }
        mesh
    }
}

#[cfg(test)]
mod ground_profile_tests {
    use super::*;
    use crate::gpx::{build_route, RawPoint};

    #[test]
    fn yard_lawns_follow_homes_across_the_chunk_seam_and_keep_other_land_clear() {
        let start = RawPoint { lat: 45., lon: 7., ele: Some(100.) };
        let route = Arc::new(build_route("yards", &[start, RawPoint { lat: 45.006, ..start }]).unwrap());
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let home =
            |x| Footprint { use_kind: BuildingUse::Home, height: 6.5, ring: vec![geo(x - 5., 50.), geo(x + 5., 50.), geo(x + 5., 60.), geo(x - 5., 60.), geo(x - 5., 50.)], ..Default::default() };
        let draw = |kind| {
            let rings = vec![vec![geo(180., 20.), geo(350., 20.), geo(350., 110.), geo(180., 110.)]];
            let scene = Scenery { areas: vec![Area { kind, rings }], ..Default::default() };
            World::with_map_course(route.clone(), None, 0., Some(&scene), &[home(CHUNK), home(CHUNK + 70.)], true)
        };
        let world = draw(AreaKind::Residential);
        let lawn = world.yard_cover(CHUNK, 70., false).unwrap();
        assert_ne!(lawn.0, world.yard_cover(CHUNK + 70., 70., false).unwrap().0);
        assert!(world.yard_cover(CHUNK, 100., false).is_none());
        assert!(draw(AreaKind::Allotments).yard_cover(CHUNK, 70., false).is_some());
        for excluded in [AreaKind::Industrial, AreaKind::Water, AreaKind::Park] {
            assert!(draw(excluded).yard_cover(CHUNK, 70., true).is_none());
        }
        let left = world.chunk(0, 0);
        let right = world.chunk(1, 0);
        let at = |i, j| (j * (CELLS + 1) + i) * 3;
        let (a, b) = (at(CELLS, 7), at(0, 7));
        assert_eq!(left.colors[a..a + 3], right.colors[b..b + 3]);
    }

    #[test]
    fn nearby_pavement_and_roadbed_use_the_same_profile() {
        let start = RawPoint { lat: 45.0, lon: 7.0, ele: Some(100.0) };
        let end = RawPoint { lat: 45.006, lon: 7.0, ele: Some(100.0) };
        let route = Arc::new(build_route("main route", &[start, end]).unwrap());
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let scene = Scenery { roads: vec![Road { kind: RoadKind::Service, oneway: false, bicycle: None, line: vec![geo(80.0, -180.0), geo(80.0, 180.0)] }], ..Default::default() };
        let mut world = World::with_map_course(route, None, 0.0, Some(&scene), &[], true);
        assert!(world.road_profiles[0].len() > 2);
        // Hold the profile level against the naturally uneven terrain and check the rendered mesh.
        world.road_profiles[0].fill(102.0);
        let mesh = world.chunk(0, 0);
        let strip: Vec<_> = mesh
            .roads
            .positions
            .chunks_exact(3)
            .zip(mesh.roads.normals.chunks_exact(3))
            .filter(|(p, normal)| (p[0] - 80.0).abs() <= 4.0 && (20.0..140.0).contains(&p[2]) && normal[1] > 0.9)
            .map(|(p, _)| p)
            .collect();
        assert!(strip.len() > 20);
        assert!(strip.iter().all(|p| (p[1] - 102.05).abs() < 0.06));
    }

    #[test]
    fn an_uphill_shoulder_does_not_sink_to_the_previous_segment() {
        let start = RawPoint { lat: 45.0, lon: 7.0, ele: Some(100.0) };
        let end = RawPoint { lat: 45.006, lon: 7.0, ele: Some(100.0) };
        let route = Arc::new(build_route("main route", &[start, end]).unwrap());
        let line = (-18..=18)
            .map(|i| {
                let (lat, lon) = route.to_lat_lon(80.0, f64::from(i * 10));
                [lat, lon]
            })
            .collect();
        let scenery = Scenery { roads: vec![Road { kind: RoadKind::Main, oneway: false, bicycle: None, line }], ..Default::default() };
        let mut world = World::with_map_course(route, None, 0.0, Some(&scenery), &[], true);
        for strip in world.scene.roads_in(0, 0) {
            if let Some((line, i)) = strip.profile_segment {
                world.road_profiles[line][i] = 100.0 + strip.a.1 * 0.05;
                world.road_profiles[line][i + 1] = 100.0 + strip.b.1 * 0.05;
            }
        }
        let mesh = world.chunk(0, 0);
        for z in 2..15 {
            let ground = mesh.positions[(z * (CELLS + 1) + 8) * 3 + 1];
            let top = 100.05 + z as f32 * 0.5;
            assert!((0.03..0.10).contains(&(top - ground)), "station {z}: road {top}, ground {ground}");
        }
    }

    #[test]
    fn mapped_ridden_ground_meets_pavement_even_if_the_gpx_height_differs() {
        let start = RawPoint { lat: 45.0, lon: 7.0, ele: Some(100.0) };
        let end = RawPoint { lat: 45.006, lon: 7.0, ele: Some(100.0) };
        let route = Arc::new(build_route("mapped road", &[start, end]).unwrap());
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let scenery = Scenery { roads: vec![Road { kind: RoadKind::Main, oneway: false, bicycle: None, line: vec![geo(0.0, -180.0), geo(0.0, 180.0)] }], ..Default::default() };
        let mut world = World::with_map_course(route, None, 0.0, Some(&scenery), &[], true);
        world.road_profiles[0].fill(104.0);
        let mesh = world.chunk(0, 0);
        for x in [0, 1] {
            let height = mesh.positions[(6 * (CELLS + 1) + x) * 3 + 1];
            assert!((height - 103.99).abs() < 0.05, "roadbed height: {height}");
        }
    }

    #[test]
    fn parallel_service_profile_does_not_raise_terrain_through_the_ridden_edge() {
        let start = RawPoint { lat: 45.0, lon: 7.0, ele: Some(100.0) };
        let end = RawPoint { lat: 45.006, lon: 7.0, ele: Some(100.0) };
        let route = Arc::new(build_route("main route", &[start, end]).unwrap());
        let geo = |x, z| {
            let (lat, lon) = route.to_lat_lon(x, z);
            [lat, lon]
        };
        let scene = Scenery { roads: vec![Road { kind: RoadKind::Service, oneway: false, bicycle: None, line: vec![geo(12.0, -180.0), geo(12.0, 180.0)] }], ..Default::default() };
        let mut world = World::with_map_course(route, None, 0.0, Some(&scene), &[], true);
        let before = world.chunk(0, 0);
        world.road_profiles[0].fill(106.0);
        let after = world.chunk(0, 0);
        // Both vertices feed terrain triangles under the 6.5 m-wide ridden pavement.
        for x in [0, 1] {
            let at = (6 * (CELLS + 1) + x) * 3 + 1;
            assert_eq!(before.positions[at], after.positions[at]);
        }
    }
}
