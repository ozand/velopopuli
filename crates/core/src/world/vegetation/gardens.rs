//! Small trees and shrubs around mapped homes. No assumed lot perimeter.
use super::{distance, Point};
use crate::world::{
    height::hash2,
    scenery::{nearest_on_segment, to_segment},
    Buildings, RoadKind, Scene, TreeClimate, BUSH, CELLS, CHUNK, TREE_FLOATS,
};

type Plant = (u8, [f32; TREE_FLOATS]);
const MAX_EXTRA: usize = 210;

fn push(out: &mut Vec<Plant>, kind: u8, (x, z): Point, y: f64, size: f64, seed: f64) {
    out.push((kind, [x as f32, (y - 0.09) as f32, z as f32, (seed * std::f64::consts::TAU) as f32, size as f32, (size * (0.9 + 0.22 * seed)) as f32, kind as f32, (0.8 + 0.32 * seed) as f32]));
}

/// Each chunk owns its half-open square. The same candidate grid and building
/// index cover both sides of a seam. The ground callback also checks the GPX,
/// paved areas, mapped ways, surveyed objects, streams and steep slopes.
pub(in crate::world) fn fill(scene: &Scene, buildings: &Buildings, (cx, cz): (i32, i32), climate: TreeClimate, ground: impl Fn(f64, f64) -> Option<f64>, out: &mut Vec<Plant>) {
    let mut homes: Vec<_> = buildings.homes_near(cx, cz).collect();
    if homes.is_empty() && !scene.allotments.touches(cx, cz) && !scene.residential.touches(cx, cz) {
        return;
    }
    homes.sort_by(|&(a, _), &(b, _)| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let (x0, z0) = (cx as f64 * CHUNK, cz as f64 * CHUNK);
    let belongs = |(x, z): Point| (x0..x0 + CHUNK).contains(&x) && (z0..z0 + CHUNK).contains(&z);
    let allowed = |(x, z): Point| !scene.water.at(x, z) && !scene.forest.at(x, z) && !scene.industrial.at(x, z) && !scene.park.at(x, z);
    let near = |p: Point, plants: &[Plant], r: f64| plants.iter().any(|(_, t)| distance(p, (t[0] as f64, t[2] as f64)) < r);
    let start = out.len();
    let streets: Vec<_> = scene.roads_in(cx, cz).filter(|s| !s.cap && !s.casing && matches!(s.kind, RoadKind::Main | RoadKind::Minor)).collect();
    // Offset a single short shrub group from the direct approach to a home.
    // Avoid even short groups near a mapped fence or an intersecting access.
    for (house, radius) in homes.into_iter().take(96) {
        if out.len() - start >= MAX_EXTRA / 3 {
            break;
        }
        let seed = hash2(house.0.floor() as i32, house.1.floor() as i32);
        if seed < 0.24 || scene.near_mapped_boundary(house.0, house.1) {
            continue;
        }
        let Some((dist, foot, s)) = streets
            .iter()
            .map(|s| {
                let p = nearest_on_segment(house, s.a, s.b);
                (distance(house, p), p, s)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
        else {
            continue;
        };
        let inset = (s.half + 4.0 + seed * 3.).max(9.8);
        if dist > radius + 27. || dist < radius + inset + 1.5 {
            continue;
        }
        let v = ((house.0 - foot.0) / dist, (house.1 - foot.1) / dist);
        let len = distance(s.a, s.b);
        if len < 0.1 || (v.0 * (s.b.0 - s.a.0) + v.1 * (s.b.1 - s.a.1)).abs() > 0.25 * len {
            continue;
        }
        let sign = if seed < 0.6 { -1. } else { 1. };
        let before = out.len();
        for n in 0..(4 + (seed * 3.) as usize) {
            let along = sign * (3.7 + n as f64 * 1.18);
            let p = (foot.0 + v.0 * inset - v.1 * along, foot.1 + v.1 * inset + v.0 * along);
            if !belongs(p) || !allowed(p) || scene.near_mapped_boundary(p.0, p.1) || near(p, &out[..before], 1.9) || buildings.near(p.0, p.1, 1.3) {
                continue;
            }
            if scene.roads_in(cx, cz).any(|w| !w.casing && to_segment(p, w.a, w.b) < w.half + 3.0) {
                continue;
            }
            if let Some(y) = ground(p.0, p.1) {
                push(out, BUSH, p, y, 0.65 + 0.20 * seed, hash2(p.0.floor() as i32, p.1.floor() as i32));
            }
        }
    }

    // One jittered candidate per 10 m square. Vary density by garden rather
    // than planting a regular row or obscuring every house.
    let side = CELLS as i32;
    let step = CHUNK / side as f64;
    for n in 0..side * side {
        if out.len() - start >= MAX_EXTRA {
            break;
        }
        // Coprime stride distributes the budget over the whole chunk.
        let k = (n * 239) % (side * side);
        let (i, j) = (cx * side + k % side, cz * side + k / side);
        let rand = |salt| hash2(i.wrapping_mul(31).wrapping_add(salt), j.wrapping_mul(37).wrapping_sub(salt));
        let p = (step * (i as f64 + 0.22 + 0.56 * rand(1)), step * (j as f64 + 0.22 + 0.56 * rand(2)));
        if !allowed(p) {
            continue;
        }
        let allotment = scene.allotments.at(p.0, p.1);
        let (d, chance) = if let Some((house, radius)) = buildings.yard_at(p.0, p.1) {
            let garden = hash2(house.0.floor() as i32, house.1.floor() as i32);
            (distance(house, p) - radius, 0.50 + garden * 0.43)
        } else if allotment || (scene.residential.at(p.0, p.1) && buildings.village_at(p)) {
            // Courtyard greenery around small settlement blocks, without
            // assuming that every residential polygon is a village.
            (5., if allotment { 0.58 } else { 0.32 })
        } else {
            continue;
        };
        if d < 1.6 || rand(3) > chance || near(p, out, 3.8) {
            continue;
        }
        let Some(y) = ground(p.0, p.1) else { continue };
        let kind = if d < 3.6 || rand(4) < 0.25 { BUSH } else { climate.kind_at(p, y, false, rand(5), rand(6)) };
        let size = if kind == BUSH { 0.52 + 0.44 * rand(7) } else { 0.68 + 0.50 * rand(7) };
        push(out, kind, p, y, size, rand(8));
    }
}

/// A second, finer layer on village approaches. Keep the planting close to
/// a mapped street or home. Empty fields beyond the settlement remain open.
pub(in crate::world) fn shelter(scene: &Scene, buildings: &Buildings, (cx, cz): (i32, i32), climate: TreeClimate, ground: impl Fn(f64, f64) -> Option<f64>, out: &mut Vec<Plant>) {
    let x0 = cx as f64 * CHUNK;
    let z0 = cz as f64 * CHUNK;
    if !buildings.has_verges(x0, z0, CHUNK) {
        return;
    }
    let roads: Vec<_> = scene.roads_in(cx, cz).filter(|s| !s.cap && !s.casing && matches!(s.kind, RoadKind::Main | RoadKind::Minor | RoadKind::Service)).collect();
    if roads.is_empty() {
        return;
    }
    // A compact occupancy grid caps neighbourhood checks even in a wood.
    const SIDE: usize = CELLS * 2;
    let step = CHUNK / SIDE as f64;
    let mut occupied = [false; SIDE * SIDE];
    let index = |x: f64, z: f64| (((z - z0) / step) as usize).min(SIDE - 1) * SIDE + (((x - x0) / step) as usize).min(SIDE - 1);
    for (_, t) in out.iter() {
        occupied[index(t[0] as f64, t[2] as f64)] = true;
    }
    let start = out.len();
    for n in 0..SIDE * SIDE {
        if out.len() - start >= 200 {
            break;
        }
        let k = (n * 239) % (SIDE * SIDE);
        if occupied[k] {
            continue;
        }
        let (i, j) = (cx * SIDE as i32 + (k % SIDE) as i32, cz * SIDE as i32 + (k / SIDE) as i32);
        let rand = |salt| hash2(i.wrapping_mul(47).wrapping_add(salt), j.wrapping_mul(59).wrapping_sub(salt));
        let (x, z) = (step * (i as f64 + 0.24 + 0.52 * rand(1)), step * (j as f64 + 0.24 + 0.52 * rand(2)));
        let p = (x, z);
        if !buildings.rural_verge(p) || scene.industrial.at(x, z) || scene.water.at(x, z) || scene.forest.at(x, z) || scene.park.at(x, z) {
            continue;
        }
        // Cluster canopies around gardens and wood edges. Leave irregular
        // gaps rather than continuing a tree row through every clearing.
        let grove = hash2(i.div_euclid(5), j.div_euclid(5));
        if rand(3) > 0.26 + 0.65 * grove {
            continue;
        }
        let garden = scene.allotments.at(x, z) || buildings.yard_at(x, z).is_some();
        let verge = roads.iter().any(|s| to_segment(p, s.a, s.b) < s.half + 22.);
        if !verge && !garden {
            continue;
        }
        let Some(y) = ground(x, z) else { continue };
        if buildings.near(x, z, 1.3) {
            continue;
        }
        let shrub = rand(4) < if garden { 0.51 } else { 0.42 };
        let kind = if shrub { BUSH } else { climate.kind_at(p, y, false, rand(5), 0.32 + 0.68 * rand(6)) };
        let size = if kind == BUSH { 0.56 + 0.54 * rand(7) } else { 0.74 + 0.52 * rand(7) };
        push(out, kind, p, y, size, rand(8));
    }
}
