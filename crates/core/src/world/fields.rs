//! Field boundaries: hedgerows, dry-stone walls and fences. The ones mapped near the route
//! (`barrier=hedge|wall|fence`, from the Overpass API) stand where the map has them; elsewhere
//! a pattern of fields is made up in the style of the region: hedgerows in Britain, Ireland
//! and the bocage of north-west France, dry-stone walls in their uplands and round the
//! Mediterranean, timber fences in the mountains and the north.

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};

use super::height::{fbm, hash2, smoothstep};
use super::mesh::TriMesh;
use super::{linear, CHUNK};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Boundary {
    Hedge,
    Wall,
    Fence,
    /// A hedge on an earth bank, as either side of a Devon lane.
    HedgeBank,
}

impl Boundary {
    /// From a way's `barrier` tag, and its `wall` tag for walls. Retaining and noise walls
    /// aren't field boundaries; nor are kerbs, gates and the rest.
    pub fn from_osm(barrier: &str, wall: Option<&str>) -> Option<Self> {
        match barrier {
            "hedge" => Some(Boundary::Hedge),
            "hedge_bank" => Some(Boundary::HedgeBank),
            "wall" if !matches!(wall, Some("retaining" | "noise_barrier" | "flood_wall" | "castle_wall")) => Some(Boundary::Wall),
            "fence" => Some(Boundary::Fence),
            _ => None,
        }
    }
}

/// A field boundary mapped near the route, as `[lat, lon]` points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MappedBoundary {
    pub kind: Boundary,
    pub line: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "BoundaryDetail::empty")]
    pub detail: BoundaryDetail,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum FenceForm {
    Rail,
    Bars,
    Panel,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Material {
    Wood,
    Metal,
    Masonry,
    Brick,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(super) struct Gate {
    pub at: [f64; 2],
    pub half: f64,
}

/// Optional survey attributes. A gate end belongs to the trimmed line,
/// never to an arbitrary chunk boundary or road-clearance cut.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BoundaryDetail {
    form: Option<FenceForm>,
    material: Option<Material>,
    height: Option<f32>,
    pub(super) gates: [Option<Gate>; 2],
}

impl BoundaryDetail {
    fn empty(&self) -> bool {
        *self == Self::default()
    }

    fn from_osm(e: &super::surface::Element) -> Self {
        let tag = |key| e.tags.get(key).map(|s| s.trim());
        let form = match tag("fence_type") {
            Some("railing" | "rail" | "post_and_rail" | "wire" | "barbed_wire" | "electric") => Some(FenceForm::Rail),
            Some("bars" | "picket" | "paling" | "chain_link" | "wire_mesh" | "metal_bars") => Some(FenceForm::Bars),
            Some("wood" | "wooden" | "board" | "solid" | "panel" | "metal_sheet" | "corrugated_metal") => Some(FenceForm::Panel),
            _ => None,
        };
        let material = match tag("material").or_else(|| tag("fence:material")).or_else(|| tag("fence_type")) {
            Some("wood" | "wooden" | "timber" | "board" | "picket" | "paling") => Some(Material::Wood),
            Some("metal" | "steel" | "iron" | "wrought_iron" | "metal_sheet" | "corrugated_metal" | "bars" | "metal_bars" | "chain_link" | "wire_mesh") => Some(Material::Metal),
            Some("concrete" | "stone" | "masonry") => Some(Material::Masonry),
            Some("brick") => Some(Material::Brick),
            _ => None,
        };
        let height = tag("height").and_then(|v| {
            let (n, factor) = if let Some(cm) = v.strip_suffix("cm") { (cm, 0.01) } else { (v.strip_suffix('m').unwrap_or(v), 1.) };
            let metres = n.trim().replace(',', ".").parse::<f32>().ok()? * factor;
            (0.3..=4.5).contains(&metres).then_some(metres)
        });
        Self { form, material, height, ..Default::default() }
    }

    pub(super) fn clipped(mut self, source: &[(f64, f64)], points: &[(f64, f64)]) -> Self {
        if points.first() != source.first() {
            self.gates[0] = None;
        }
        if points.last() != source.last() {
            self.gates[1] = None;
        }
        self
    }
}

/// The hedges, walls and fences in an Overpass reply to [`super::way_query`].
pub fn parse_boundaries(json: &str) -> Result<Vec<MappedBoundary>, String> {
    Ok(mapped_boundaries(&super::surface::Reply::parse(json)?.elements, &mut Vec::new()))
}

/// Split before resampling or chunking so a gate remains open across tile seams.
/// Only a node belonging to this way can interrupt its boundary.
pub(super) fn mapped_boundaries(elements: &[super::surface::Element], replaced: &mut Vec<Vec<[f64; 2]>>) -> Vec<MappedBoundary> {
    let gates: std::collections::HashMap<_, _> = elements
        .iter()
        .filter_map(|e| {
            e.lat.zip(e.lon)?;
            let default = match e.tags.get("barrier")?.as_str() {
                "gate" | "lift_gate" | "swing_gate" | "sliding_gate" => 3.5,
                "entrance" | "kissing_gate" | "stile" => 1.5,
                _ => return None,
            };
            let width = super::surface::tagged_width(e.tags.get("width").map(String::as_str), None).unwrap_or(default);
            Some((e.id?, width.min(12.) / 2.))
        })
        .collect();
    let mut out = Vec::new();
    for e in elements {
        let Some(kind) = e.tags.get("barrier").and_then(|b| Boundary::from_osm(b, e.tags.get("wall").map(String::as_str))) else { continue };
        let line: Vec<_> = e.geometry.iter().map(|p| [p.lat, p.lon]).collect();
        if line.len() < 2 {
            continue;
        }
        let detail = BoundaryDetail::from_osm(e);
        if e.nodes.len() != line.len() || !e.nodes.iter().any(|id| gates.contains_key(id)) {
            out.push(MappedBoundary { kind, line, detail });
            continue;
        }
        let mut start = 0;
        for end in 1..line.len() {
            if end + 1 < line.len() && !gates.contains_key(&e.nodes[end]) {
                continue;
            }
            let mut segment = line[start..=end].to_vec();
            for index in [start, end] {
                if let Some(&radius) = gates.get(&e.nodes[index]) {
                    trim_gate(&mut segment, radius);
                }
                segment.reverse();
            }
            let ends = [start, end].map(|i| gates.get(&e.nodes[i]).map(|&half| Gate { at: line[i], half }));
            if segment.len() >= 2 {
                out.push(MappedBoundary { kind, line: segment, detail: BoundaryDetail { gates: ends, ..detail } });
            } else {
                // A gate can consume a whole short return. Keep its planting
                // exclusion as a single point with no drawable fence edge.
                for gate in ends.into_iter().flatten() {
                    out.push(MappedBoundary { kind, line: vec![gate.at], detail: BoundaryDetail { gates: [Some(gate), None], ..detail } });
                }
            }
            start = end;
        }
        replaced.push(line);
    }
    out
}

/// Consume short edges too, e.g. where a gate is attached to a bend.
fn trim_gate(line: &mut Vec<[f64; 2]>, mut metres: f64) {
    for i in 1..line.len() {
        let [lat, lon] = line[i - 1];
        let [y, x] = line[i];
        let len = crate::gpx::haversine(lat, lon, y, x);
        if len > metres {
            line.drain(..i - 1);
            line[0] = [lat + (y - lat) * metres / len, lon + (x - lon) * metres / len];
            return;
        }
        metres -= len;
    }
    line.clear();
}

/// Boundaries are drawn in pieces this long at most, each standing on the ground at its ends.
pub(super) const PIECE: f64 = 6.0;

/// One unbroken stretch of boundary, as points in the local frame.
pub(super) struct Run {
    pub detail: BoundaryDetail,
    pub kind: Boundary,
    pub points: Vec<(f64, f64)>,
}

/// A stretch of a made-up field's edge, before it is known what stands there.
pub(super) struct Edge {
    pub points: Vec<(f64, f64)>,
    /// The middle of the whole edge (which may reach into other chunks), to decide its kind by.
    pub middle: (f64, f64),
    /// The edge's own random number, in [0, 1).
    pub roll: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Region {
    /// Britain and Ireland.
    Hedgerows,
    /// The bocage of Normandy, Brittany and the Loire: small fields, all hedged.
    Bocage,
    /// Terraces and stony fields.
    Mediterranean,
    /// Scandinavia.
    North,
    /// The rest of Europe: big open fields, the odd hedge or fence.
    Continental,
    Elsewhere,
}

impl Region {
    pub fn at(lat: f64, lon: f64) -> Region {
        let (lat_in, lon_in) = (|lo: f64, hi: f64| lat >= lo && lat < hi, |lo: f64, hi: f64| lon >= lo && lon < hi);
        if lat_in(49.8, 61.0) && lon_in(-11.0, 2.0) {
            Region::Hedgerows
        } else if lat_in(46.5, 49.8) && lon_in(-5.5, 0.5) {
            Region::Bocage
        } else if lat_in(34.0, 44.5) && lon_in(-10.0, 36.0) {
            Region::Mediterranean
        } else if lat_in(58.0, 72.0) && lon_in(4.0, 32.0) {
            Region::North
        } else if lat_in(34.0, 72.0) && lon_in(-11.0, 45.0) {
            Region::Continental
        } else {
            Region::Elsewhere
        }
    }
}

/// How fields are laid out and bounded where a ride goes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Countryside {
    pub region: Region,
    tree_line: f64,
    /// Which way the field pattern runs, the same for a whole ride.
    angle: f64,
    /// A field's rough width, metres.
    size: f64,
    /// The share of field edges that have a boundary at all.
    density: f64,
}

impl Countryside {
    pub fn new(lat: f64, lon: f64, tree_line: f64) -> Self {
        let region = Region::at(lat, lon);
        let (size, density) = match region {
            Region::Hedgerows => (110.0, 0.85),
            Region::Bocage => (85.0, 0.9),
            Region::Mediterranean => (70.0, 0.5),
            Region::North => (120.0, 0.45),
            Region::Continental => (150.0, 0.3),
            Region::Elsewhere => (180.0, 0.45),
        };
        let angle = hash2((lat * 100.0) as i32, (lon * 100.0) as i32) * PI;
        Countryside { region, tree_line, angle, size, density }
    }

    /// What bounds a field edge whose middle is `height` metres up; `roll` is the edge's own
    /// random number. `None` on bare mountainside, above the trees.
    pub fn kind(&self, height: f64, roll: f64) -> Option<Boundary> {
        if height > self.tree_line + 50.0 {
            return None;
        }
        // Mountain pastures are fenced, outside Britain and Ireland, whose hills are walled.
        let mountain = smoothstep(800.0, 1400.0, height);
        Some(match self.region {
            Region::Hedgerows if roll < smoothstep(200.0, 330.0, height) => Boundary::Wall,
            Region::Hedgerows | Region::Bocage if roll > 0.93 => Boundary::Fence,
            Region::Hedgerows | Region::Bocage => Boundary::Hedge,
            _ if roll < mountain => Boundary::Fence,
            Region::Mediterranean if roll < 0.75 => Boundary::Wall,
            Region::Continental if roll < 0.55 => Boundary::Hedge,
            Region::Mediterranean => Boundary::Hedge,
            Region::North | Region::Continental | Region::Elsewhere => Boundary::Fence,
        })
    }

    /// Whether narrow lanes run between hedge banks.
    pub fn lanes_banked(&self) -> bool {
        matches!(self.region, Region::Hedgerows | Region::Bocage)
    }

    /// Whether walls are of warmer stone: round the Mediterranean.
    pub fn warm(&self) -> bool {
        self.region == Region::Mediterranean
    }

    /// The made-up field edges in chunk `(cx, cz)`: a jittered grid turned to the ride's own
    /// angle, its edges wandering a little, cut into pieces. A piece belongs to the chunk holding
    /// its middle, so neighbouring chunks share nothing and miss nothing.
    pub fn edges(&self, cx: i32, cz: i32) -> Vec<Edge> {
        let (c, s) = (self.angle.cos(), self.angle.sin());
        let to_grid = |x: f64, z: f64| (x * c + z * s, -x * s + z * c);
        let from_grid = |u: f64, v: f64| (u * c - v * s, u * s + v * c);
        let (x0, z0) = (cx as f64 * CHUNK, cz as f64 * CHUNK);
        let corners = [(x0, z0), (x0 + CHUNK, z0), (x0, z0 + CHUNK), (x0 + CHUNK, z0 + CHUNK)].map(|(x, z)| to_grid(x, z));
        let range = |f: fn(&(f64, f64)) -> f64| {
            let (lo, hi) = corners.iter().map(f).fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)));
            ((lo / self.size).floor() as i32 - 1, (hi / self.size).ceil() as i32 + 1)
        };
        let ((i0, i1), (j0, j1)) = (range(|p| p.0), range(|p| p.1));
        let size = self.size;
        let corner = |i: i32, j: i32| {
            let jitter = |a: i32, b: i32| (hash2(a, b) - 0.5) * 0.5 * size;
            from_grid(i as f64 * size + jitter(i.wrapping_mul(7) + 1, j.wrapping_mul(13) - 3), j as f64 * size + jitter(i.wrapping_mul(11) - 5, j.wrapping_mul(3) + 2))
        };
        let inside = |p: (f64, f64)| p.0 >= x0 && p.0 < x0 + CHUNK && p.1 >= z0 && p.1 < z0 + CHUNK;
        let mut edges = Vec::new();
        for j in j0..j1 {
            for i in i0..i1 {
                for (di, dj) in [(1, 0), (0, 1)] {
                    let (si, sj) = (i.wrapping_mul(2) + di, j.wrapping_mul(2) + dj);
                    if hash2(si.wrapping_mul(17) + 3, sj.wrapping_mul(29) - 1) > self.density {
                        continue;
                    }
                    let (a, b) = (corner(i, j), corner(i + di, j + dj));
                    let len = (b.0 - a.0).hypot(b.1 - a.1);
                    let n = (len / PIECE).ceil().max(1.0) as usize;
                    let across = ((a.1 - b.1) / len, (b.0 - a.0) / len);
                    let points: Vec<(f64, f64)> = (0..=n)
                        .map(|k| {
                            let t = k as f64 / n as f64;
                            let p = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
                            let wander = (PI * t).sin() * 4.0 * fbm(p.0 / 45.0 + 1.7, p.1 / 45.0 - 2.3);
                            (p.0 + across.0 * wander, p.1 + across.1 * wander)
                        })
                        .collect();
                    let (middle, roll) = (((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0), hash2(si.wrapping_mul(5) - 7, sj.wrapping_mul(23) + 11));
                    for run in runs(&points, |p, q| inside(((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0))) {
                        edges.push(Edge { points: run, middle, roll });
                    }
                }
            }
        }
        edges
    }
}

/// Splits a line into the unbroken runs of pieces (from one point to the next) that `keep` keeps.
pub(super) fn runs(points: &[(f64, f64)], keep: impl Fn((f64, f64), (f64, f64)) -> bool) -> Vec<Vec<(f64, f64)>> {
    let mut out: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut open = false;
    for w in points.windows(2) {
        if !keep(w[0], w[1]) {
            open = false;
            continue;
        }
        match out.last_mut() {
            Some(run) if open => run.push(w[1]),
            _ => out.push(vec![w[0], w[1]]),
        }
        open = true;
    }
    out
}

/// A hedge's or wall's cross-section, from one foot over the top to the other: (across, up,
/// which of `colours`). Feet are that far below the ground; the rest is scaled by the height,
/// `tall.0` plus up to `tall.1`. Colours are in sRGB.
struct Section {
    profile: &'static [(f64, f64, usize)],
    tall: (f64, f64),
    colours: &'static [[f64; 3]],
}

const LEAVES: [[f64; 3]; 3] = [[0.16, 0.25, 0.11], [0.24, 0.37, 0.16], [0.30, 0.44, 0.19]];
const HEDGE: Section = Section { profile: &[(-0.85, -0.5, 0), (-0.8, 0.65, 1), (0.0, 1.0, 2), (0.8, 0.65, 1), (0.85, -0.5, 0)], tall: (1.5, 0.7), colours: &LEAVES };
const WALL: Section =
    Section { profile: &[(-0.34, -0.4, 0), (-0.26, 1.0, 1), (0.26, 1.0, 2), (0.34, -0.4, 0)], tall: (1.0, 0.3), colours: &[[0.38, 0.37, 0.34], [0.52, 0.51, 0.47], [0.44, 0.43, 0.40]] };
const WARM_WALL: Section = Section { colours: &[[0.52, 0.46, 0.37], [0.66, 0.59, 0.47], [0.58, 0.53, 0.44]], ..WALL };
/// Steep grassy earth to about 1.2 m with a hedge on top: 2.6 to 3.4 m in all.
const HEDGE_BANK: Section = Section {
    profile: &[(-1.4, -0.5, 3), (-1.05, 0.4, 4), (-0.8, 0.45, 1), (-0.7, 0.85, 1), (0.0, 1.0, 2), (0.7, 0.85, 1), (0.8, 0.45, 1), (1.05, 0.4, 4), (1.4, -0.5, 3)],
    tall: (2.6, 0.8),
    colours: &[LEAVES[0], LEAVES[1], LEAVES[2], [0.30, 0.31, 0.18], [0.27, 0.35, 0.17]],
};

impl Run {
    pub fn draw(&self, mesh: &mut TriMesh, points: &[(f64, f64)], ys: &[f64], seed: i32, warm: bool, residential: bool) {
        let mut detail = self.detail.clipped(&self.points, points);
        if self.kind == Boundary::Fence && detail.form.is_none() && (residential || detail.material.is_some()) {
            detail.form = Some(FenceForm::Panel);
        }
        draw_detail(mesh, self.kind, points, ys, seed, warm, detail);
    }
}

/// Adds a run of boundary to `mesh`, standing on the ground at `ys` (one height per point).
/// `seed` varies its height and colour; `warm` makes a wall of warmer stone.
pub(super) fn draw(mesh: &mut TriMesh, kind: Boundary, points: &[(f64, f64)], ys: &[f64], seed: i32, warm: bool) {
    draw_detail(mesh, kind, points, ys, seed, warm, BoundaryDetail::default());
}

/// Decorative frontages never become survey records or gate posts.
pub(super) fn draw_front(mesh: &mut TriMesh, points: &[(f64, f64); 3], ys: &[f64; 3], seed: f64) {
    let height = 1.05 + 0.52 * seed;
    let detail = BoundaryDetail {
        form: Some(if seed < 0.32 { FenceForm::Rail } else { FenceForm::Panel }),
        material: Some(if seed > 0.82 { Material::Metal } else { Material::Wood }),
        height: Some(height as f32),
        ..Default::default()
    };
    draw_detail(mesh, Boundary::Fence, points, ys, (seed * 1_000_000.) as i32, false, detail);
    // Closed, capped terminal posts give the short section a finished edge.
    // Stay centred over the reserved run and leave the entrance open.
    let trim = if detail.material == Some(Material::Metal) { [0.23, 0.28, 0.32] } else { [0.37, 0.24, 0.15] };
    for i in [0, 2] {
        let (x, z) = points[i];
        let top = ys[i] + height + 0.07;
        super::venue::post(mesh, [x, ys[i] - 0.2, z], height + 0.27, 0.21, trim);
        super::venue::post(mesh, [x, top, z], 0.07, 0.28, [0.57, 0.53, 0.44]);
    }
    if detail.form == Some(FenceForm::Panel) {
        let rail = |i: usize| [points[i].0, ys[i] + height * 0.93, points[i].1];
        for i in 0..2 {
            super::venue::beam(mesh, rail(i), rail(i + 1), 0.13, 0.085, trim);
        }
    }
}

fn draw_detail(mesh: &mut TriMesh, kind: Boundary, points: &[(f64, f64)], ys: &[f64], seed: i32, warm: bool, detail: BoundaryDetail) {
    let n = points.len();
    if n < 2 {
        return;
    }
    let r = |k: usize, salt: i32| hash2(seed.wrapping_mul(31).wrapping_add(k as i32), salt);
    // Across each point: the average of the pieces either side, so bends don't open gaps.
    let across: Vec<(f64, f64)> = (0..n)
        .map(|k| {
            let (a, b) = (points[k.saturating_sub(1)], points[(k + 1).min(n - 1)]);
            let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
            ((a.1 - b.1) / len, (b.0 - a.0) / len)
        })
        .collect();
    let at = |k: usize, (side, up): (f64, f64)| [points[k].0 + across[k].0 * side, ys[k] + up, points[k].1 + across[k].1 * side];
    let along = |k: usize| {
        let (a, b) = (points[k], points[k + 1]);
        let len = (b.0 - a.0).hypot(b.1 - a.1).max(1e-9);
        ((b.0 - a.0) / len, (b.1 - a.1) / len)
    };
    let finish = match detail.material {
        Some(Material::Wood) => Some([0.49, 0.32, 0.19]),
        Some(Material::Metal) => Some([0.33, 0.40, 0.42]),
        Some(Material::Masonry) => Some([0.62, 0.60, 0.55]),
        Some(Material::Brick) => Some([0.63, 0.34, 0.24]),
        None => None,
    };
    let panel = detail.form == Some(FenceForm::Panel);
    let fence_height = detail.height.map(f64::from).unwrap_or(if panel { 1.65 } else { 1.25 });
    // Move the entire post into the remaining fence, preserving the surveyed opening.
    for (gate, end, other) in [(detail.gates[0], 0, 1), (detail.gates[1], n - 1, n - 2)] {
        if gate.is_some() {
            let (x, z) = points[end];
            let (dx, dz) = (points[other].0 - x, points[other].1 - z);
            let d = dx.hypot(dz);
            if d >= 0.4 {
                let t = 0.18 / d;
                let base = [x + t * dx, ys[end] + t * (ys[other] - ys[end]) - 0.15, z + t * dz];
                super::venue::post(mesh, base, fence_height + 0.31, 0.24, finish.unwrap_or([0.39, 0.37, 0.32]));
            }
        }
    }
    match kind {
        Boundary::Hedge | Boundary::Wall | Boundary::HedgeBank => {
            // Sunk into the ground a little, so a slope across it leaves no gap.
            let Section { profile, tall, colours } = match kind {
                Boundary::Hedge => HEDGE,
                Boundary::HedgeBank => HEDGE_BANK,
                _ if warm => WARM_WALL,
                _ => WALL,
            };
            let height: Vec<f64> = (0..n).map(|k| detail.height.map_or(tall.0 + tall.1 * r(k, 3), f64::from)).collect();
            let shade: Vec<f64> = (0..n).map(|k| 0.85 + 0.3 * r(k, 5)).collect();
            let place = |k: usize, q: (f64, f64, usize)| at(k, (q.0, if q.1 < 0.0 { q.1 } else { q.1 * height[k] }));
            let colour = |k: usize, q: usize| {
                let base = colours[profile[q].2];
                let tint = if kind == Boundary::Wall { finish.unwrap_or(base) } else { base };
                linear(tint.map(|v| (v * shade[k]).min(1.0)))
            };
            for (k, &(ax, az)) in across.iter().enumerate().take(n - 1) {
                for q in 0..profile.len() - 1 {
                    let (dl, du) = (profile[q + 1].0 - profile[q].0, profile[q + 1].1 - profile[q].1);
                    let facing = [-du * ax, dl, -du * az];
                    mesh.quad(
                        [place(k, profile[q]), place(k + 1, profile[q]), place(k + 1, profile[q + 1]), place(k, profile[q + 1])],
                        facing,
                        [colour(k, q), colour(k + 1, q), colour(k + 1, q + 1), colour(k, q + 1)],
                    );
                }
            }
            // The ends.
            for (k, d) in [(0, along(0)), (n - 1, along(n - 2))] {
                let out = if k == 0 { [-d.0, 0.0, -d.1] } else { [d.0, 0.0, d.1] };
                for q in 1..profile.len() - 1 {
                    let c = colour(k, 1);
                    mesh.triangle([place(k, profile[0]), place(k, profile[q]), place(k, profile[q + 1])], out, [c, c, c], [[0.0; 2]; 3]);
                }
            }
        }
        Boundary::Fence => {
            let wood = finish.unwrap_or(if r(0, 9) < 0.5 { [0.45, 0.36, 0.27] } else { [0.50, 0.48, 0.44] });
            for half in 0..2 * n - 1 {
                if (half == 0 && detail.gates[0].is_some()) || (half == 2 * n - 2 && detail.gates[1].is_some()) {
                    continue;
                }
                let k = half / 2;
                let (p, y) = if half % 2 == 0 { (points[k], ys[k]) } else { (((points[k].0 + points[k + 1].0) / 2.0, (points[k].1 + points[k + 1].1) / 2.0), (ys[k] + ys[k + 1]) / 2.0) };
                let c = linear(wood.map(|v| v * (0.85 + 0.3 * r(half, 5))));
                let (d, x) = (if k + 1 < n { along(k) } else { along(k - 1) }, across[k]);
                let corner = |s: f64, t: f64, up: f64| [p.0 + d.0 * s + x.0 * t, y + up, p.1 + d.1 * s + x.1 * t];
                const W: f64 = 0.07;
                for (s0, t0, s1, t1, facing) in [(-W, -W, W, -W, [-x.0, 0.0, -x.1]), (W, W, -W, W, [x.0, 0.0, x.1]), (-W, W, -W, -W, [-d.0, 0.0, -d.1]), (W, -W, W, W, [d.0, 0.0, d.1])] {
                    mesh.quad([corner(s0, t0, -0.3), corner(s1, t1, -0.3), corner(s1, t1, fence_height), corner(s0, t0, fence_height)], facing, [c; 4]);
                }
            }
            for (k, &x) in across.iter().enumerate().take(n - 1) {
                let c = linear(wood.map(|v| v * (0.85 + 0.3 * r(k, 7))));
                if detail.form == Some(FenceForm::Bars) {
                    let (a, b) = (points[k], points[k + 1]);
                    let count = ((b.0 - a.0).hypot(b.1 - a.1) / 0.38).ceil().min(18.) as usize;
                    for i in 1..count {
                        if 2 * i == count {
                            continue;
                        }
                        let t = i as f64 / count as f64;
                        let base = [a.0 + (b.0 - a.0) * t, ys[k] + (ys[k + 1] - ys[k]) * t, a.1 + (b.1 - a.1) * t];
                        super::venue::post(mesh, base, fence_height * 0.95, 0.065, wood);
                    }
                }
                let bands: &[(f64, f64)] = if panel { &[(-0.08, 0.93)] } else { &[(0.40, 0.48), (0.80, 0.88)] };
                for &(bottom, top) in bands {
                    let rail = |j: usize, h: f64| [points[j].0, ys[j] + h * fence_height, points[j].1];
                    let (a0, a1, b0, b1) = (rail(k, bottom), rail(k, top), rail(k + 1, bottom), rail(k + 1, top));
                    mesh.quad([a0, b0, b1, a1], [x.0, 0.0, x.1], [c; 4]);
                    mesh.quad([a0, a1, b1, b0], [-x.0, 0.0, -x.1], [c; 4]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_fences_retain_surveyed_finish_and_residential_defaults() {
        let reply = r#"{"elements":[
            {"id":1,"tags":{"barrier":"fence","fence_type":"bars","material":"steel","height":"185 cm"},"geometry":[{"lat":0,"lon":0},{"lat":0,"lon":0.001}]},
            {"id":2,"tags":{"barrier":"fence","fence_type":"wood","height":"1,8 m"},"geometry":[{"lat":0,"lon":0},{"lat":0,"lon":0.001}]},
            {"id":3,"tags":{"barrier":"fence","height":"200"},"geometry":[{"lat":0,"lon":0},{"lat":0,"lon":0.001}]}
        ]}"#;
        let boundaries = parse_boundaries(reply).unwrap();
        let bars = boundaries[0].detail;
        let boards = boundaries[1].detail;
        assert_eq!(bars.form, Some(FenceForm::Bars));
        assert_eq!(bars.material, Some(Material::Metal));
        assert_eq!(boards.material, Some(Material::Wood));
        assert!(boundaries[2].detail.empty());
        assert_eq!(serde_json::from_slice::<Vec<MappedBoundary>>(&serde_json::to_vec(&boundaries).unwrap()).unwrap(), boundaries);
        let old: MappedBoundary = serde_json::from_str(r#"{"kind":"fence","line":[[0,0],[0,0.001]]}"#).unwrap();
        let draw = |detail, residential| {
            let run = Run { kind: Boundary::Fence, points: vec![(0., 0.), (5., 0.)], detail };
            let mut mesh = TriMesh::default();
            run.draw(&mut mesh, &run.points, &[0., 0.], 3, false, residential);
            mesh
        };
        let maximum = |m: &TriMesh| m.positions.chunks_exact(3).map(|p| p[1]).fold(0., f32::max);
        assert!((maximum(&draw(bars, false)) - 1.85).abs() < 0.001);
        assert!((maximum(&draw(boards, true)) - 1.8).abs() < 0.001);
        assert!(draw(bars, true).vertices() > draw(boards, true).vertices());
        assert_eq!(draw(bars, false).positions, draw(bars, true).positions);
        assert_ne!(draw(boards, true).colors, draw(BoundaryDetail { material: Some(Material::Metal), ..boards }, true).colors);
        assert!(maximum(&draw(old.detail, true)) > maximum(&draw(old.detail, false)));
    }

    #[test]
    fn gate_posts_stay_out_of_the_passage_and_off_chunk_cuts() {
        let points = [(0., 0.), (5., 0.), (10., 0.)];
        let gates = BoundaryDetail { gates: [Some(Gate { at: [0., 0.], half: 2. }); 2], form: Some(FenceForm::Panel), ..Default::default() };
        let fragment = gates.clipped(&points, &points[..2]);
        assert_eq!(fragment.gates.map(|g| g.is_some()), [true, false]);
        assert_eq!(fragment.clipped(&points[..2], &points[1..2]).gates, [None, None]);
        let run = Run { kind: Boundary::Fence, points: points.to_vec(), detail: gates };
        let mut mesh = TriMesh::default();
        run.draw(&mut mesh, &points, &[0., 0., 0.], 0, false, false);
        assert!(mesh.positions.chunks_exact(3).all(|p| (0. ..=10.).contains(&p[0])));
        for x in [0., 10.] {
            assert!(mesh.positions.chunks_exact(3).any(|p| (p[0] - x).abs() < 0.4 && p[1] > 1.7));
        }
    }

    #[test]
    fn a_gate_wider_than_its_fence_still_excludes_planting() {
        let reply = r#"{"elements":[{"id":2,"tags":{"barrier":"gate"},"lat":0,"lon":0},
            {"tags":{"barrier":"fence"},"nodes":[2,3],"geometry":[{"lat":0,"lon":0},{"lat":0,"lon":0.000001}]}]}"#;
        let route = crate::gpx::build_route("gate", &[-0.001, 0.001].map(|lon| crate::gpx::RawPoint { lat: 0., lon, ele: None })).unwrap();
        let scene = crate::world::Scene::new(&route, &crate::world::Scenery { boundaries: parse_boundaries(reply).unwrap(), ..Default::default() });
        let (x, z) = route.to_local(0., 0.);
        assert!(scene.near_gate(x, z, 2.));
        assert!(scene.boundaries.is_empty());
    }

    #[test]
    fn only_a_gate_on_the_mapped_boundary_leaves_an_opening() {
        let reply = r#"{"elements":[
            {"id":5,"lat":0,"lon":0,"tags":{"barrier":"gate","width":"4 m"}},
            {"id":10,"tags":{"barrier":"fence"},"nodes":[4,5,6,7],"geometry":[
             {"lat":0,"lon":-0.0001},{"lat":0,"lon":0},{"lat":0,"lon":0.000001},{"lat":0,"lon":0.0001}]},
            {"id":11,"tags":{"barrier":"hedge"},"nodes":[1,2,3],"geometry":[
             {"lat":0,"lon":-0.0001},{"lat":0,"lon":0},{"lat":0,"lon":0.0001}]}
        ]}"#;
        let boundaries = parse_boundaries(reply).unwrap();
        assert_eq!(boundaries, super::super::parse_way_details(reply).unwrap().boundaries);
        assert_eq!(boundaries.len(), 3);
        assert_eq!(boundaries[0].line.len(), 2);
        assert_eq!(boundaries[1].line.len(), 2);
        assert_eq!(boundaries[2].line.len(), 3);
        assert_eq!(boundaries[0].detail.gates.map(|g| g.is_some()), [false, true]);
        assert_eq!(boundaries[1].detail.gates.map(|g| g.is_some()), [true, false]);
        assert_eq!(boundaries[2].detail.gates, [None, None]);
        let route = crate::gpx::build_route("gate", &[-0.001, 0.001].map(|lon| crate::gpx::RawPoint { lat: 0., lon, ele: None })).unwrap();
        let scene = crate::world::Scene::new(&route, &crate::world::Scenery { boundaries: boundaries.clone(), ..Default::default() });
        let (x, z) = route.to_local(0., 0.);
        assert!(scene.near_gate(x - 3.99, z, 2.) && scene.near_gate(x + 3.99, z, 2.));
        assert!(!scene.near_gate(x + 4.01, z, 2.));
        let x = |p: [f64; 2]| p[1] * crate::gpx::M_PER_DEG;
        assert!((x(boundaries[0].line[1]) + 2.).abs() < 0.001);
        assert!((x(boundaries[1].line[0]) - 2.).abs() < 0.001);
        assert!(parse_boundaries(r#"{"elements":[{"id":2,"tags":{"barrier":"gate"},"lat":0,"lon":0}]}"#).unwrap().is_empty());
    }

    #[test]
    fn a_mapped_access_beside_a_home_tints_only_ground_and_keeps_the_driveway_open() {
        use crate::gpx::{build_route, RawPoint};
        use crate::world::{buildings::BuildingUse, Footprint, Road, RoadKind, Scenery, World};
        use std::sync::Arc;
        let r = Arc::new(build_route("road", &[45., 45.006].map(|lat| RawPoint { lat, lon: 7., ele: Some(100.) })).unwrap());
        let geo = |x, z| {
            let (lat, lon) = r.to_lat_lon(x, z);
            [lat, lon]
        };
        let draw = |use_kind, access| {
            let home = Footprint { use_kind, height: 6.5, ring: vec![geo(94., 60.), geo(105., 60.), geo(105., 80.), geo(94., 80.), geo(94., 60.)], ..Default::default() };
            let mut scenery = Scenery::default();
            if access {
                scenery.roads.push(Road { kind: RoadKind::Service, oneway: false, bicycle: None, line: vec![geo(80., 10.), geo(80., 120.)] });
            }
            World::with_map_course(r.clone(), None, 0., Some(&scenery), &[home], true).chunk(0, 0)
        };
        let home = draw(BuildingUse::Home, true);
        let other = draw(BuildingUse::Other, true);
        assert_eq!(home.positions, other.positions);
        assert_eq!(home.roads.positions, other.roads.positions);
        assert!(!home.roads.positions.is_empty());
        assert_ne!(home.colors, other.colors);
        assert_eq!(draw(BuildingUse::Home, false).colors, draw(BuildingUse::Other, false).colors);
    }

    #[test]
    fn boundaries_follow_the_region() {
        let devon = Countryside::new(50.7, -3.5, 1700.0);
        assert_eq!(devon.region, Region::Hedgerows);
        // Hedges in the valleys, mostly walls on the moors.
        assert_eq!(devon.kind(100.0, 0.5), Some(Boundary::Hedge));
        assert_eq!(devon.kind(450.0, 0.5), Some(Boundary::Wall));
        assert_eq!(Region::at(48.4, -2.0), Region::Bocage);
        // Fences on alpine pastures, nothing above the trees; walls in Provence.
        let alps = Countryside::new(45.1, 6.1, 1900.0);
        assert_eq!(alps.kind(1500.0, 0.5), Some(Boundary::Fence));
        assert_eq!(alps.kind(2100.0, 0.5), None);
        assert_eq!(Countryside::new(43.7, 5.5, 2000.0).kind(300.0, 0.3), Some(Boundary::Wall));
        assert_eq!(Region::at(61.0, 10.0), Region::North);
    }

    #[test]
    fn neighbouring_chunks_share_no_piece_of_a_field_edge() {
        let c = Countryside::new(50.7, -3.5, 1700.0);
        let pieces = |cx: i32, cz: i32| -> Vec<((i64, i64), (i64, i64))> {
            let key = |p: (f64, f64)| ((p.0 * 100.0).round() as i64, (p.1 * 100.0).round() as i64);
            c.edges(cx, cz).iter().flat_map(|e| e.points.windows(2).map(|w| (key(w[0]), key(w[1]))).collect::<Vec<_>>()).collect()
        };
        let (a, b) = (pieces(0, 0), pieces(1, 0));
        assert!(!a.is_empty() && !b.is_empty());
        assert!(a.iter().all(|p| !b.contains(p)));
        // And each piece's middle is in its own chunk.
        for e in c.edges(1, 0) {
            for w in e.points.windows(2) {
                let mid = ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0);
                assert!(mid.0 >= CHUNK && mid.0 < 2.0 * CHUNK && mid.1 >= 0.0 && mid.1 < CHUNK);
            }
        }
    }
}
