//! Representative ground and a longitudinal grade for roads laid across terrain.

const SAMPLE_STEP: f64 = 5.0;
pub(super) const RIDDEN_PROFILE_RADIUS: f64 = 35.0;
pub(super) const NEARBY_PROFILE_RADIUS: f64 = 70.0;
// A few metres of anomalous elevation in a DEM cell should not carry the same
// weight as the ground sampled along the rest of the road.
const RESIDUAL_LIMIT: f64 = 1.25;

type Point = (f64, f64);

/// Median of nearby ground across a road, including its center.
pub(super) fn corridor_height(point: Point, direction: Point, ground: &impl Fn(f64, f64) -> f64) -> f64 {
    let len = direction.0.hypot(direction.1);
    let normal = if len > 1e-6 { (-direction.1 / len, direction.0 / len) } else { (0.0, 1.0) };
    let mut heights = [0.0; 5];
    let mut count = 0;
    for offset in [-6.0, -3.0, 0.0, 3.0, 6.0] {
        let height = ground(point.0 + normal.0 * offset, point.1 + normal.1 * offset);
        if height.is_finite() {
            heights[count] = height;
            count += 1;
        }
    }
    if count == 0 {
        return f64::NAN;
    }
    heights[..count].sort_unstable_by(f64::total_cmp);
    (heights[(count - 1) / 2] + heights[count / 2]) * 0.5
}

/// Fit grade against distance, with an optional previous fit for downweighting
/// samples that sit well above or below the surrounding profile.
fn fit(samples: &[f64], center: usize, step: f64, radius: f64, previous: Option<(f64, f64)>) -> Option<(f64, f64)> {
    let mut weight = 0.0;
    let (mut x, mut y, mut xx, mut xy) = (0.0, 0.0, 0.0, 0.0);
    for (i, &height) in samples.iter().enumerate() {
        let distance = (i as f64 - center as f64) * step;
        let mut w = (1.0 - distance.abs() / radius).max(0.0);
        if !height.is_finite() || w == 0.0 {
            continue;
        }
        if let Some((origin, grade)) = previous {
            let residual = height - (origin + grade * distance);
            w *= RESIDUAL_LIMIT / residual.abs().max(RESIDUAL_LIMIT);
        }
        weight += w;
        x += w * distance;
        y += w * height;
        xx += w * distance * distance;
        xy += w * distance * height;
    }
    if weight == 0.0 {
        return None;
    }
    let variance = xx - x * x / weight;
    let grade = if variance > 1e-8 { (xy - x * y / weight) / variance } else { 0.0 };
    Some(((y - grade * x) / weight, grade))
}

/// One smooth ground profile for the whole road, interpolated back to its
/// original vertices. Uniform probes stop a cluster of closely spaced vertices
/// from outweighing an equally long, sparsely mapped stretch. A one-sided linear
/// fit preserves grade up to the ends, where the road approaches a junction.
pub(super) fn corridor_profile(points: &[Point], radius: f64, ground: impl Fn(f64, f64) -> f64) -> Vec<f64> {
    let Some(&first) = points.first() else {
        return Vec::new();
    };
    let mut knots = vec![(first, 0.0)];
    let stations: Vec<_> = points
        .iter()
        .map(|&point| {
            let (last, station) = *knots.last().unwrap();
            let length = (point.0 - last.0).hypot(point.1 - last.1);
            if length > 1e-6 && length.is_finite() {
                knots.push((point, station + length));
                station + length
            } else {
                station
            }
        })
        .collect();
    let total = *stations.last().unwrap();
    if total == 0.0 {
        return vec![corridor_height(first, (1.0, 0.0), &ground); points.len()];
    }

    let intervals = (total / SAMPLE_STEP).ceil() as usize;
    let step = total / intervals as f64;
    let mut segment = 0;
    let samples: Vec<_> = (0..=intervals)
        .map(|i| {
            let station = i as f64 * step;
            while segment + 2 < knots.len() && knots[segment + 1].1 < station {
                segment += 1;
            }
            let [(a, from), (b, to)] = [knots[segment], knots[segment + 1]];
            let direction = (b.0 - a.0, b.1 - a.1);
            let t = ((station - from) / (to - from)).clamp(0.0, 1.0);
            corridor_height((a.0 + direction.0 * t, a.1 + direction.1 * t), direction, &ground)
        })
        .collect();

    let reach = (radius / step).ceil() as usize;
    let fitted: Vec<_> = samples
        .iter()
        .enumerate()
        .map(|(i, &height)| {
            let from = i.saturating_sub(reach);
            let local = &samples[from..(i + reach + 1).min(samples.len())];
            let center = i - from;
            let mut line = fit(local, center, step, radius, None);
            for _ in 0..2 {
                line = fit(local, center, step, radius, line);
            }
            line.map_or(height, |(height, _)| height)
        })
        .collect();

    stations
        .into_iter()
        .map(|station| {
            let index = (station / step).clamp(0.0, intervals as f64);
            let i = (index as usize).min(intervals - 1);
            let t = index - i as f64;
            if t == 0.0 {
                fitted[i]
            } else if t == 1.0 {
                fitted[i + 1]
            } else {
                fitted[i] * (1.0 - t) + fitted[i + 1] * t
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_steady_grade_at_irregular_points_and_both_ends() {
        let points = [(0.0, 0.0), (0.0, 0.0), (3.4, 0.0), (5.0, 0.0), (38.0, 0.0), (110.0, 0.0), (110.0, 0.0)];
        let profile = corridor_profile(&points, RIDDEN_PROFILE_RADIUS, |x, z| 80.0 + 0.025 * x + 0.1 * z);
        assert_eq!(profile.len(), points.len());
        for ((x, _), height) in points.into_iter().zip(profile) {
            assert!((height - (80.0 + 0.025 * x)).abs() < 1e-8);
        }
    }

    #[test]
    fn rejects_a_centerline_artifact_and_a_narrow_cross_corridor_bump() {
        let points: Vec<_> = (0..=30).map(|i| (f64::from(i * 5), 0.0)).collect();
        let profile = corridor_profile(&points, RIDDEN_PROFILE_RADIUS, |x, z| {
            if (x - 30.0).abs() < 3.0 && z.abs() < 1.0 {
                112.0
            } else if (x - 75.0).abs() < 3.0 {
                112.0
            } else {
                100.0
            }
        });
        assert!((profile[6] - 100.0).abs() < 1e-8);
        assert!(profile.iter().all(|h| (h - 100.0).abs() < 0.5), "{profile:?}");
    }

    #[test]
    fn handles_a_point_and_a_very_short_stretch() {
        assert!(corridor_profile(&[], RIDDEN_PROFILE_RADIUS, |_, _| 20.0).is_empty());
        assert_eq!(corridor_profile(&[(4.0, 6.0); 3], RIDDEN_PROFILE_RADIUS, |_, _| 20.0), [20.0; 3]);
        let result = corridor_profile(&[(0.0, 0.0), (0.2, 0.0), (1.0, 0.0)], RIDDEN_PROFILE_RADIUS, |x, _| 15.0 + 0.1 * x);
        for (height, expected) in result.into_iter().zip([15.0, 15.02, 15.1]) {
            assert!((height - expected).abs() < 1e-8);
        }
    }

    #[test]
    fn longer_profile_removes_repeating_waves_without_flattening_the_grade() {
        let points: Vec<_> = (0..=80).map(|i| (f64::from(i) * 5.0, 0.0)).collect();
        let grade = |x: f64| 100.0 + x * 0.015;
        let ground = |x: f64, _: f64| grade(x) + 2.0 * (x * std::f64::consts::TAU / 64.0).sin();
        let narrow = corridor_profile(&points, RIDDEN_PROFILE_RADIUS, ground);
        let wide = corridor_profile(&points, NEARBY_PROFILE_RADIUS, ground);
        let error = |profile: &[f64]| (20..60).map(|i| (profile[i] - grade(points[i].0)).abs()).sum::<f64>() / 40.0;
        assert!(error(&wide) < error(&narrow) * 0.4);
        assert!(error(&wide) < 0.25);
        assert!(((wide[60] - wide[20]) - 3.0).abs() < 0.3);
    }
}
