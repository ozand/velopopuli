use std::fmt::Write;

use super::{StepKind, Workout};

fn escape_xml(value: &str) -> Result<String, String> {
    let mut escaped = String::new();
    for ch in value.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            '\t' => escaped.push_str("&#9;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => return Err("The workout text contains a character that cannot be written to ZWO.".into()),
            _ => escaped.push(ch),
        }
    }
    Ok(escaped)
}

/// Writes a Zwift workout file with the same step times and relative power targets.
pub fn encode_zwo(workout: &Workout) -> Result<String, String> {
    if workout.steps.is_empty() || !workout.duration().is_finite() {
        return Err("The workout needs steps with a finite total duration.".into());
    }
    let name = escape_xml(&workout.name)?;
    let description = escape_xml(&workout.description)?;
    let mut xml = format!("<workout_file>\n  <name>{name}</name>\n  <description>{description}</description>\n  <sportType>bike</sportType>\n  <workout>\n");
    let mut cues: Vec<_> = workout.cues.iter().collect();
    if cues.iter().any(|cue| !cue.at_s.is_finite()) {
        return Err("The workout contains an invalid text cue time.".into());
    }
    cues.sort_by(|a, b| a.at_s.total_cmp(&b.at_s));
    let mut cues = cues.into_iter().peekable();
    let mut start = 0.0;
    for (index, step) in workout.steps.iter().enumerate() {
        if !step.duration_s.is_finite() || step.duration_s <= 0.0 || step.cadence.is_some_and(|cadence| !cadence.is_finite()) {
            return Err(format!("Step {} has an invalid duration or cadence.", index + 1));
        }
        let tag = match step.kind {
            StepKind::Power if step.from == step.to => "SteadyState",
            StepKind::Power => "Ramp",
            StepKind::Free => "FreeRide",
            StepKind::Max => "MaxEffort",
        };
        write!(xml, "    <{tag} Duration=\"{}\"", step.duration_s).unwrap();
        if step.kind == StepKind::Power {
            if !step.from.is_finite() || !step.to.is_finite() {
                return Err(format!("Step {} has an invalid power target.", index + 1));
            }
            if step.from == step.to {
                write!(xml, " Power=\"{}\"", step.from).unwrap();
            } else {
                write!(xml, " PowerLow=\"{}\" PowerHigh=\"{}\"", step.from, step.to).unwrap();
            }
        }
        if let Some(cadence) = step.cadence {
            write!(xml, " Cadence=\"{cadence}\"").unwrap();
        }
        xml.push_str(">\n");

        let end = start + step.duration_s;
        let last = index + 1 == workout.steps.len();
        while let Some(cue) = cues.next_if(|cue| last || cue.at_s < end) {
            let time = cue.at_s - start;
            let message = escape_xml(&cue.text)?;
            writeln!(xml, "      <textevent timeoffset=\"{time}\" message=\"{message}\"/>").unwrap();
        }
        writeln!(xml, "    </{tag}>").unwrap();
        start = end;
    }
    xml.push_str("  </workout>\n</workout_file>\n");
    Ok(xml)
}
