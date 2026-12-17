//! Assemble split OSM relation members and cap a building without spanning its courtyards.
use super::{Building, BuildingMesh, Member, PLAIN};

type Ring = Vec<[f64; 2]>;

pub(super) fn member_rings(members: &[Member], role: &str) -> Vec<(usize, Ring)> {
    let mut chains: Vec<_> = members
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == role && m.geometry.len() >= 2)
        .filter_map(|(i, m)| {
            let line: Option<Ring> = m.geometry.iter().map(|p| p.map(|p| [p.lat, p.lon])).collect();
            line.map(|line| (i, line))
        })
        .collect();
    let mut rings = vec![];
    while let Some((i, mut line)) = chains.pop() {
        // OSM member direction is independent of its position in the perimeter.
        while line.first() != line.last() {
            let end = line.last();
            let Some(j) = chains.iter().position(|(_, next)| next.first() != next.last() && (next.first() == end || next.last() == end)) else { break };
            let (_, mut next) = chains.swap_remove(j);
            if next.last() == end {
                next.reverse();
            }
            line.extend(next.into_iter().skip(1));
        }
        if line.len() >= 4 && line.first() == line.last() {
            rings.push((i, line));
        }
    }
    rings
}

pub(super) fn courtyard_roof(mesh: &mut BuildingMesh, b: &Building, top: f64, colour: [f32; 3]) {
    horizontal_face(mesh, b, top, colour, 1.);
}

/// Between consecutive vertex ordinates the intersections with each ring are
/// linear and keep their order. Each even/odd pair encloses one solid strip.
pub(super) fn horizontal_face(mesh: &mut BuildingMesh, b: &Building, y: f64, colour: [f32; 3], normal: f64) {
    let rings = std::iter::once(&b.ring).chain(&b.holes);
    let mut cuts: Vec<_> = rings.clone().flatten().map(|p| p.1).collect();
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    let mut spans = Vec::new();
    for pair in cuts.windows(2) {
        let (lo, hi) = (pair[0], pair[1]);
        spans.clear();
        for ring in rings.clone() {
            for i in 0..ring.len() {
                let (a, c) = (ring[i], ring[(i + 1) % ring.len()]);
                if a.1.min(c.1) > lo || a.1.max(c.1) < hi {
                    continue;
                }
                let x = |z| a.0 + (c.0 - a.0) * ((z - a.1) / (c.1 - a.1));
                spans.push((x(lo), x(hi)));
            }
        }
        spans.sort_by(|a, b| (a.0 + a.1).total_cmp(&(b.0 + b.1)));
        for interval in spans.chunks_exact(2) {
            let (left, right) = (interval[0], interval[1]);
            let (a, b, c, d) = ([left.0, y, lo], [right.0, y, lo], [right.1, y, hi], [left.1, y, hi]);
            for face in [[a, b, c], [a, c, d]] {
                mesh.triangle(face, [0., normal, 0.], [colour; 3], [PLAIN; 3]);
            }
        }
    }
}
