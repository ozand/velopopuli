use super::{haversine, parse_gpx, parse_gpx_document, parse_iso_time, read_gpx_doc, read_point, RawPoint};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingGap {
    before: usize,
    pub from: [f64; 2],
    pub to: [f64; 2],
    pub distance: f64,
    pub seconds: Option<f64>,
}

pub struct Recording {
    pub name: String,
    pub points: Vec<RawPoint>,
    pub gaps: Vec<RecordingGap>,
}

impl Recording {
    pub fn outline(&self) -> Vec<Vec<[f64; 2]>> {
        let mut start = 0;
        self.gaps
            .iter()
            .map(|gap| gap.before + 1)
            .chain(std::iter::once(self.points.len()))
            .map(|end| {
                let part = &self.points[start..end];
                start = end;
                let step = part.len().div_ceil(300).max(1);
                let last = part.len() - 1;
                (0..last).step_by(step).chain(std::iter::once(last)).map(|i| [part[i].lat, part[i].lon]).collect()
            })
            .collect()
    }

    /// Build a new GPX without changing the imported recording. Route suggestions
    /// must still connect to the original points in the right order.
    pub fn repaired_gpx(&self, fallback_name: &str, repairs: &[String]) -> Result<String, String> {
        if self.gaps.is_empty() || self.gaps.len() != repairs.len() {
            return Err("Plan a repair for every recording gap before importing.".into());
        }
        let mut points = Vec::new();
        let mut start = 0;
        for (gap, text) in self.gaps.iter().zip(repairs) {
            let repair = parse_gap_repair(text, gap.from, gap.to)?;
            points.extend_from_slice(&self.points[start..=gap.before]);
            points.extend(repair);
            start = gap.before + 1;
        }
        points.extend_from_slice(&self.points[start..]);
        let name = if self.name.is_empty() { fallback_name } else { &self.name };
        Ok(crate::waymarked::to_gpx(name, &points.iter().map(|p| ([p.lat, p.lon], p.ele)).collect::<Vec<_>>()))
    }
}

/// Parse and validate a proposal before showing or importing it.
pub fn parse_gap_repair(text: &str, from: [f64; 2], to: [f64; 2]) -> Result<Vec<RawPoint>, String> {
    let (_, repair) = parse_gpx(text)?;
    let connects = |p: RawPoint, endpoint: [f64; 2]| haversine(p.lat, p.lon, endpoint[0], endpoint[1]) <= 50.0;
    if !connects(repair[0], from) || !connects(repair[repair.len() - 1], to) {
        return Err("The planned repair does not connect to both sides of the gap.".into());
    }
    Ok(repair)
}

/// A large displacement is a gap if the GPX explicitly starts a new track segment
/// or there is a pause out of proportion with the recording cadence.
pub fn inspect_recording(text: &str) -> Result<Recording, String> {
    let doc = read_gpx_doc(text)?;
    let (name, points) = parse_gpx_document(&doc)?;
    let samples: Vec<_> = doc
        .descendants()
        .filter(|n| n.has_tag_name("trkpt"))
        .filter(|&n| read_point(n).is_some())
        .map(|n| {
            let segment = n.ancestors().find(|p| p.has_tag_name("trkseg")).map(|p| p.id());
            let timestamp = n.children().find(|c| c.has_tag_name("time")).and_then(|c| c.text()).and_then(parse_iso_time);
            (segment, timestamp)
        })
        .collect();
    let mut gaps = Vec::new();
    if samples.len() == points.len() {
        let changes: Vec<_> = samples
            .windows(2)
            .map(|w| {
                let (a, b) = (w[0], w[1]);
                let segment_break = a.0.zip(b.0).is_some_and(|(from, to)| from != to);
                let elapsed = a.1.zip(b.1).map(|(from, to)| to - from).filter(|seconds| *seconds > 0.0);
                (segment_break, elapsed)
            })
            .collect();
        let mut intervals: Vec<f64> = changes.iter().filter_map(|&(segment_break, elapsed)| if segment_break { None } else { elapsed }).collect();
        intervals.sort_by(f64::total_cmp);
        let median = if intervals.len() >= 3 { intervals[(intervals.len() - 1) / 2] } else { 5.0 };
        let minimum_pause = (4.0 * median).max(20.0);
        for (before, (w, (segment_break, seconds))) in points.windows(2).zip(changes).enumerate() {
            if !segment_break && seconds.is_none_or(|seconds| seconds < minimum_pause) {
                continue;
            }
            let (a, b) = (w[0], w[1]);
            let distance = haversine(a.lat, a.lon, b.lat, b.lon);
            if distance >= 100.0 {
                gaps.push(RecordingGap { before, from: [a.lat, a.lon], to: [b.lat, b.lon], distance, seconds });
            }
        }
    }
    Ok(Recording { name, points, gaps })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(jump: bool, timed: bool) -> String {
        let mut text = String::from("<gpx xmlns=\"http://www.topografix.com/GPX/1/1\"><trk><name>Test route</name><trkseg>");
        for i in 0..6 {
            let (lon, minute) = if jump && i >= 3 { (0.0220 + i as f64 * 0.0001, 7) } else { (i as f64 * 0.0001, 0) };
            text.push_str(&format!("<trkpt lat=\"0\" lon=\"{lon}\"><ele>100</ele>"));
            if timed {
                text.push_str(&format!("<time>2026-01-02T00:{minute:02}:{i:02}Z</time>"));
            }
            text.push_str("</trkpt>");
        }
        text.push_str("</trkseg></trk></gpx>");
        text
    }

    #[test]
    fn splits_the_preview_at_a_timed_recording_gap() {
        let inspected = inspect_recording(&fixture(true, true)).unwrap();
        assert_eq!(inspected.gaps.len(), 1);
        assert!(inspected.gaps[0].distance > 2400.0);
        assert_eq!(inspected.gaps[0].seconds, Some(421.0));
        assert_eq!(inspected.outline().iter().map(Vec::len).collect::<Vec<_>>(), [3, 3]);
    }

    #[test]
    fn skips_normal_rides_and_untimed_plans() {
        assert!(inspect_recording(&fixture(false, true)).unwrap().gaps.is_empty());
        assert!(inspect_recording(&fixture(true, false)).unwrap().gaps.is_empty());
    }

    #[test]
    fn splits_explicitly_disconnected_segments_even_without_ordered_timestamps() {
        let split = |mut text: String| {
            let at = text.match_indices("</trkpt>").nth(2).unwrap().0 + "</trkpt>".len();
            text.insert_str(at, "</trkseg><trkseg>");
            text
        };
        let without_time = split(fixture(true, false));
        let reset_time = split(fixture(true, true)).replace("00:07:03Z", "00:00:00Z");
        for text in [without_time, reset_time] {
            let inspected = inspect_recording(&text).unwrap();
            assert_eq!(inspected.gaps.len(), 1);
            assert_eq!(inspected.gaps[0].seconds, None);
            assert_eq!(inspected.outline().iter().map(Vec::len).collect::<Vec<_>>(), [3, 3]);
        }
    }

    #[test]
    fn only_a_complete_repair_with_matching_endpoints_can_be_imported() {
        let original = fixture(true, true);
        let inspected = inspect_recording(&original).unwrap();
        assert!(inspected.repaired_gpx("Route", &[]).is_err());
        assert!(inspected.repaired_gpx("Route", &[fixture(false, false)]).is_err());
        let gap = &inspected.gaps[0];
        assert!(parse_gap_repair(&fixture(false, false), gap.from, gap.to).is_err());
        let bend = [0.002, 0.011];
        let suggestion = crate::waymarked::to_gpx("Suggestion", &[(gap.from, Some(100.0)), (bend, Some(102.0)), (gap.to, Some(100.0))]);
        let repaired = inspected.repaired_gpx("Route", &[suggestion]).unwrap();
        let (_, points) = parse_gpx(&repaired).unwrap();
        assert_eq!([points[4].lat, points[4].lon], bend);
        assert_eq!(points[4].ele, Some(102.0));
        assert_eq!(inspect_recording(&original).unwrap().gaps.len(), 1);
    }
}
