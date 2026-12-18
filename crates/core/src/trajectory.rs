//! Advisory checks on the horizontal line actually drawn for the rider.
//! Offset changes alone are not jumps when a new carriageway has a different axis.
use crate::world::World;
use serde::Serialize;

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    SideShift,
    LongStep,
}

#[derive(Debug, Serialize)]
pub struct Finding {
    pub distance: f64,
    pub lat: f64,
    pub lon: f64,
    pub kind: Kind,
    pub metres: f64,
}

type Point = (f64, f64);

fn delta(a: Point, b: Point) -> Point {
    (b.0 - a.0, b.1 - a.1)
}

fn unit((x, z): Point) -> Point {
    let len = x.hypot(z).max(1e-8);
    (x / len, z / len)
}

pub fn inspect(world: &World) -> Vec<Finding> {
    let r = &world.route;
    let points: Vec<_> = (0..r.n).map(|i| world.rider_position(i)).collect();
    check(&points, r.step, |p| r.to_lat_lon(p.0, p.1), |i| world.mapped_bend(i))
}

fn check(points: &[Point], step: f64, geo: impl Fn(Point) -> Point, mapped_bend: impl Fn(usize) -> bool) -> Vec<Finding> {
    let mut findings: Vec<Finding> = Vec::new();
    if step <= 0. || !step.is_finite() {
        return findings;
    }
    let span = (12.0 / step).ceil() as usize;
    let mut last = None;
    let mut worst = 0.;
    for (i, pair) in points.windows(2).enumerate() {
        let (dx, dz) = delta(pair[0], pair[1]);
        let length = dx.hypot(dz);
        // Compare with the approach and departure, excluding this step. A
        // consistent bend changes both headings and is not a lateral jump.
        let incoming = unit(delta(points[i.saturating_sub(span)], pair[0]));
        let outgoing = unit(delta(pair[1], points[(i + 1 + span).min(points.len() - 1)]));
        let straight = incoming.0 * outgoing.0 + incoming.1 * outgoing.1 > 0.85;
        let (tx, tz) = unit((incoming.0 + outgoing.0, incoming.1 + outgoing.1));
        let side = (dx * tz - dz * tx).abs();
        let (kind, metres, score) = if length > 1.45 * step {
            (Kind::LongStep, length, length / step - 1.)
        } else if straight && side > (0.4 * step).max(1.) {
            // The broad chords can straddle two different bends. Confirm
            // the lateral displacement against the adjacent tangents when
            // the rider stays on a curved, continuous mapped surface.
            if i > 0 && i + 2 < points.len() && mapped_bend(i) {
                let a = unit(delta(points[i - 1], pair[0]));
                let b = unit(delta(pair[1], points[i + 2]));
                let (x, z) = unit((a.0 + b.0, a.1 + b.1));
                if (dx * z - dz * x).abs() <= (0.4 * step).max(1.) && length <= 1.05 * step {
                    continue;
                }
            }
            (Kind::SideShift, side, side / step)
        } else {
            continue;
        };
        let distance = (i + 1) as f64 * step;
        let (lat, lon) = geo(pair[1]);
        let finding = Finding { distance, lat, lon, kind, metres };
        if last.is_some_and(|d| distance - d <= 20.) {
            if score > worst {
                *findings.last_mut().unwrap() = finding;
                worst = score;
            }
        } else {
            findings.push(finding);
            worst = score;
        }
        last = Some(distance);
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_shifts_in_metres_at_different_resolutions() {
        for step in [2.5, 5., 10.] {
            let line: Vec<_> = (0..24).map(|i| (i as f64 * step, if i >= 8 { 0.65 * step } else { 0. })).collect();
            let found = check(&line, step, |p| p, |_| false);
            assert_eq!(found.len(), 1);
            assert!(matches!(found[0].kind, Kind::SideShift));
            assert_eq!(found[0].distance, 8. * step);
            assert_eq!(found[0].lat, 8. * step);
            assert!((found[0].metres - 0.65 * step).abs() < 0.001);
        }
    }

    #[test]
    fn one_sample_excursion_is_grouped_but_a_later_jump_is_separate() {
        let line: Vec<_> = (0..35).map(|i| (i as f64 * 5., if i == 8 || i == 22 { 3. } else { 0. })).collect();
        let findings = check(&line, 5., |p| p, |_| false);
        assert_eq!(findings.len(), 2);
        assert!(findings.iter().all(|f| matches!(f.kind, Kind::SideShift)));
    }

    #[test]
    fn supported_bend_needs_local_evidence_but_a_true_jump_is_still_reported() {
        let line = |angles: &[f64]| {
            let mut p = vec![(0., 0.)];
            for &angle in angles {
                let (x, z) = *p.last().unwrap();
                let (sin, cos) = angle.to_radians().sin_cos();
                p.push((x + 5. * cos, z + 5. * sin));
            }
            p
        };
        // The turning interval is backed by both incident directions. A
        // longer chord cuts through the gentle S-bend and overstates it.
        let bend = line(&[0., 0., 12., 31., 12., 0., 0.]);
        assert!(!check(&bend, 5., |p| p, |_| false).is_empty());
        assert!(check(&bend, 5., |p| p, |_| true).is_empty());
        for angles in [[0., 0., 0., 36., 0., 0., 0.], [0., 0., 0., 36., -36., 0., 0.]] {
            let jumps = check(&line(&angles), 5., |p| p, |_| true);
            assert!(!jumps.is_empty());
        }
    }

    #[test]
    fn ordinary_curve_and_empty_track_are_quiet_but_a_gap_is_located() {
        let curve: Vec<_> = (0..40)
            .map(|i| {
                let a = i as f64 / 8.;
                (40. * a.cos(), 40. * a.sin())
            })
            .collect();
        assert!(check(&curve, 5., |p| p, |_| false).is_empty());
        assert!(check(&[], 5., |p| p, |_| false).is_empty());
        let found = check(&[(0., 0.), (5., 0.), (15., 0.)], 5., |p| p, |_| false);
        assert!(matches!(found[0].kind, Kind::LongStep));
        assert_eq!(found[0].metres, 10.);
    }
}
