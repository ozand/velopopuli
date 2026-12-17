//! Local MCP tools for training history and the workout library.
use std::io::{self, BufRead, Read, Write};
use std::time::{Duration, Instant};

use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use velopopuli_core::types::RideSummary;
use velopopuli_core::workout::Step;

use crate::{history, library, store::Store};

const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
const MAX_FRAME: u64 = 128 * 1024;
const MAX_PAGE: usize = 100;
const CALLS_PER_SECOND: u8 = 20;
const TOOLS: [(&str, &str); 5] = [
    ("list_rides", "List saved rides, optionally within a UTC date range. Incomplete routes are included."),
    ("get_ride", "Read the training summary of a saved ride."),
    ("list_workouts", "List saved and built-in workouts."),
    ("get_workout", "Read a workout, including its structured steps."),
    ("create_workout", "Save a structured workout in the local Workouts library."),
];

pub fn run(store: &Store, version: &str) -> Result<(), String> {
    serve(io::stdin().lock(), io::stdout().lock(), store, version).map_err(|error| error.to_string())
}

fn serve(mut input: impl BufRead, mut output: impl Write, store: &Store, version: &str) -> io::Result<()> {
    let mut line = Vec::new();
    let mut connection = Connection { phase: Phase::New, window: Instant::now(), calls: 0 };
    loop {
        line.clear();
        if (&mut input).take(MAX_FRAME + 1).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let response = if line.len() as u64 > MAX_FRAME {
            if line.last() != Some(&b'\n') {
                input.skip_until(b'\n')?;
            }
            Some(rpc_error(Value::Null, -32700, "MCP message exceeds 128 KiB"))
        } else {
            match serde_json::from_slice(&line) {
                Ok(request) => dispatch(request, &mut connection, store, version),
                Err(_) => Some(rpc_error(Value::Null, -32700, "Invalid JSON")),
            }
        };
        if let Some(response) = response {
            serde_json::to_writer(&mut output, &response)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

#[derive(PartialEq, Eq)]
enum Phase {
    New,
    AwaitingReady,
    Ready,
}

fn dispatch(request: Value, connection: &mut Connection, store: &Store, version: &str) -> Option<Value> {
    let Some(method) = request["method"].as_str().filter(|_| request["jsonrpc"] == "2.0") else {
        return Some(rpc_error(Value::Null, -32600, "Invalid JSON-RPC request"));
    };
    let Some(id) = request.get("id").cloned() else {
        if method == "notifications/initialized" && connection.phase == Phase::AwaitingReady {
            connection.phase = Phase::Ready;
        }
        return None;
    };
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Some(rpc_error(Value::Null, -32600, "Invalid request ID"));
    }
    let params = &request["params"];
    if request.get("params").is_some_and(|params| !params.is_object()) {
        return Some(rpc_error(id, -32602, "MCP request params must be an object"));
    }
    Some(match method {
        "ping" => rpc_result(id, json!({})),
        "initialize" if connection.phase == Phase::New => {
            let Some(requested) = params["protocolVersion"].as_str().filter(|s| !s.is_empty()) else {
                return Some(rpc_error(id, -32602, "Missing protocolVersion"));
            };
            let negotiated = if VERSIONS.contains(&requested) { requested } else { VERSIONS[0] };
            connection.phase = Phase::AwaitingReady;
            rpc_result(
                id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "velopopuli", "version": version}
                }),
            )
        }
        "initialize" => rpc_error(id, -32600, "MCP is already initialized"),
        _ if connection.phase != Phase::Ready => rpc_error(id, -32002, "MCP is not initialized"),
        "tools/list" => rpc_result(id, json!({"tools": tool_definitions()})),
        "tools/call" if connection.allow_call() => tool_call(id, params, store),
        "tools/call" => rpc_error(id, -32000, "Too many tool calls. Retry in one second."),
        _ => rpc_error(id, -32601, "Method not found"),
    })
}

struct Connection {
    phase: Phase,
    window: Instant,
    calls: u8,
}

impl Connection {
    fn allow_call(&mut self) -> bool {
        if self.window.elapsed() >= Duration::from_secs(1) {
            self.window = Instant::now();
            self.calls = 0;
        }
        if self.calls >= CALLS_PER_SECOND {
            return false;
        }
        self.calls += 1;
        true
    }
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn tool_call(id: Value, params: &Value, store: &Store) -> Value {
    let Some(name) = params["name"].as_str() else {
        return rpc_error(id, -32602, "Missing tool name");
    };
    if !TOOLS.iter().any(|(tool, _)| *tool == name) {
        return rpc_error(id, -32602, "Unknown VeloPopuli tool");
    }
    let empty = json!({});
    let arguments = params.get("arguments").unwrap_or(&empty);
    if !arguments.is_object() {
        return rpc_error(id, -32602, "Tool arguments must be an object");
    }
    let result = execute_tool(name, arguments, store)
        .and_then(|data| {
            let text = data.to_string();
            if text.len() as u64 > MAX_FRAME {
                return Err("Tool result is too large. For lists, retry with a smaller limit.".into());
            }
            Ok(json!({"content": [{"type": "text", "text": text}], "structuredContent": data}))
        })
        .unwrap_or_else(|error| json!({"content": [{"type": "text", "text": error}], "isError": true}));
    rpc_result(id, result)
}

fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn tool_definitions() -> Vec<Value> {
    let paging = json!({
        "limit": {"type": "integer", "minimum": 1, "maximum": MAX_PAGE, "default": 50},
        "offset": {"type": "integer", "minimum": 0, "default": 0}
    });
    let mut rides = paging.clone();
    rides["fromMs"] = json!({"type": "integer", "minimum": 0, "description": "Inclusive start time in Unix milliseconds (UTC)."});
    rides["toMs"] = json!({"type": "integer", "minimum": 0, "description": "Exclusive end time in Unix milliseconds (UTC)."});
    let id = object_schema(json!({"id": {"type": "string", "pattern": "^[a-zA-Z0-9_-]+$", "minLength": 1, "maxLength": 80}}), &["id"]);
    let step = object_schema(
        json!({
            "kind": {"type": "string", "enum": ["power", "free", "max"]},
            "durationS": {"type": "number", "exclusiveMinimum": 0, "maximum": 604800},
            "from": {"type": "number", "minimum": 0, "maximum": 10, "description": "Starting FTP fraction, e.g. 0.8 for 80%. Use 0 for free or max."},
            "to": {"type": "number", "minimum": 0, "maximum": 10, "description": "Ending FTP fraction. Use 0 for free or max."},
            "cadence": {"type": ["number", "null"], "minimum": 1, "maximum": 250, "description": "Optional target cadence in rpm."}
        }),
        &["kind", "durationS", "from", "to"],
    );
    let create = object_schema(
        json!({"name": {"type": "string", "minLength": 1, "maxLength": 120}, "description": {"type": "string", "maxLength": 2000}, "steps": {"type": "array", "minItems": 1, "maxItems": 1024, "items": step}}),
        &["name", "steps"],
    );
    TOOLS
        .iter()
        .zip([object_schema(rides, &[]), id.clone(), object_schema(paging, &[]), id, create])
        .map(|((name, description), input_schema)| {
            json!({
                "name": name, "description": description, "inputSchema": input_schema,
                "annotations": {"readOnlyHint": *name != "create_workout", "destructiveHint": false, "openWorldHint": false}
            })
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RideList {
    from_ms: Option<u64>,
    to_ms: Option<u64>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ById {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewWorkout {
    name: String,
    #[serde(default)]
    description: String,
    steps: Vec<Step>,
}

fn read_arguments<T: DeserializeOwned>(arguments: &Value) -> Result<T, String> {
    T::deserialize(arguments).map_err(|error| format!("Invalid tool arguments: {error}"))
}

fn item_id(arguments: &Value) -> Result<String, String> {
    let ById { id } = read_arguments(arguments)?;
    if id.is_empty() || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err("Supply a valid ID returned by a list tool".into());
    }
    Ok(id)
}

fn page_limit(limit: Option<usize>) -> Result<usize, String> {
    let limit = limit.unwrap_or(50);
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(format!("limit must be between 1 and {MAX_PAGE}"));
    }
    Ok(limit)
}

fn page(items: impl Iterator<Item = Value>, offset: usize, limit: usize) -> Value {
    let mut items: Vec<_> = items.skip(offset).take(limit + 1).collect();
    let next = if items.len() > limit {
        items.pop();
        Some(offset + limit)
    } else {
        None
    };
    json!({"items": items, "nextOffset": next})
}

fn ride_summary(ride: &RideSummary) -> Value {
    json!({
        "id": ride.id, "routeName": ride.route_name, "startedAt": ride.started_at,
        "durationS": ride.duration_s, "distanceM": ride.distance_m, "ascentM": ride.ascent_m,
        "avgPowerW": ride.avg_power, "maxPowerW": ride.max_power, "normalizedPowerW": ride.np,
        "avgHeartRateBpm": ride.avg_hr, "maxHeartRateBpm": ride.max_hr, "avgCadenceRpm": ride.avg_cadence,
        "avgSpeedMps": ride.avg_speed, "energyKj": ride.kj, "tss": ride.tss,
        "routeCompleted": ride.completed, "workoutName": ride.workout
    })
}

fn execute_tool(name: &str, arguments: &Value, store: &Store) -> Result<Value, String> {
    match name {
        "list_rides" => {
            let RideList { from_ms, to_ms, offset, limit } = read_arguments(arguments)?;
            let limit = page_limit(limit)?;
            if matches!((from_ms, to_ms), (Some(from), Some(to)) if from >= to) {
                return Err("fromMs must be earlier than toMs".into());
            }
            let rides = history::read_rides(store)?;
            let matching = rides.iter().filter(|ride| from_ms.is_none_or(|from| ride.started_at >= from) && to_ms.is_none_or(|to| ride.started_at < to));
            Ok(page(matching.map(ride_summary), offset, limit))
        }
        "get_ride" => {
            let id = item_id(arguments)?;
            let rides = history::read_rides(store)?;
            let ride = rides.iter().find(|r| r.id == id).ok_or("Ride ID was not found")?;
            let mut result = ride_summary(ride);
            let durations = velopopuli_core::fitness::CURVE_DURATIONS;
            let n = ride.curve.len().min(durations.len());
            if n > 0 {
                result["powerCurve"] = json!({"durationsS": &durations[..n], "watts": &ride.curve[..n]});
            }
            Ok(result)
        }
        "list_workouts" => {
            let Page { offset, limit } = read_arguments(arguments)?;
            let limit = page_limit(limit)?;
            let workouts = library::list_workouts(store)?;
            let summaries = workouts.iter().map(|workout| {
                json!({
                    "id": workout.id, "name": workout.name, "durationS": workout.duration_s,
                    "tss": workout.stress, "builtIn": workout.built_in
                })
            });
            Ok(page(summaries, offset, limit))
        }
        "get_workout" => {
            let workout = library::load_workout(store, &item_id(arguments)?).ok_or("Workout ID was not found")?;
            Ok(json!({"id": workout.id, "name": workout.name, "description": workout.description, "steps": workout.steps, "cues": workout.cues}))
        }
        "create_workout" => {
            let NewWorkout { name, description, steps } = read_arguments(arguments)?;
            if arguments["steps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
                .any(|step| step.keys().any(|key| !matches!(key.as_str(), "kind" | "durationS" | "from" | "to" | "cadence")))
            {
                return Err("Each workout step supports only kind, durationS, from, to and cadence".into());
            }
            let id = library::create_workout(store, name, description, steps)?;
            Ok(json!({"id": id}))
        }
        _ => Err("Unknown VeloPopuli tool".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("velopopuli-mcp-{}", uuid::Uuid::new_v4().simple())))
        }

        fn store(&self) -> Store {
            Store::new(self.0.clone())
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn call(id: u64, name: &str, arguments: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
    }

    fn exchange(store: &Store, calls: Vec<Value>) -> Vec<Value> {
        let start = [
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": VERSIONS[0], "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        ];
        let frames: String = start.into_iter().chain(calls).map(|request| format!("{request}\n")).collect();
        let mut output = Vec::new();
        serve(frames.as_bytes(), &mut output, store, "test").unwrap();
        String::from_utf8(output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    #[test]
    fn negotiates_stdio_and_only_lists_workout_and_ride_tools() {
        let fixture = Fixture::new();
        let list = json!({"jsonrpc": "2.0", "id": "list", "method": "tools/list"});
        let replies = exchange(&fixture.store(), vec![list, call(2, "delete_workout", json!({}))]);
        assert_eq!(replies.len(), 3); // The ready notification yields no response.
        assert_eq!(replies[0]["result"]["protocolVersion"], VERSIONS[0]);
        assert_eq!(replies[1]["id"], "list");
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect::<Vec<_>>(), TOOLS.map(|(name, _)| name));
        assert_eq!(replies[2]["error"]["code"], -32602);
    }

    #[test]
    fn recovers_after_an_oversized_stdio_message() {
        let fixture = Fixture::new();
        let oversized = " ".repeat(MAX_FRAME as usize + 8);
        let input = format!("{oversized}\n{}\n", json!({"jsonrpc": "2.0", "id": 8, "method": "ping"}));
        let mut output = Vec::new();
        serve(input.as_bytes(), &mut output, &fixture.store(), "test").unwrap();
        let replies: Vec<Value> = String::from_utf8(output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(replies[0]["error"]["code"], -32700);
        assert_eq!(replies[1]["result"], json!({}));
    }

    fn sample_ride(id: &str, ms: u64) -> Value {
        json!({
            "id": id, "routeId": "route", "routeName": "Loop", "startedAt": ms,
            "durationS": 600, "distanceM": 1000, "ascentM": 10, "avgPower": 150, "maxPower": 180,
            "np": 160, "avgHr": 120, "maxHr": 135, "avgCadence": 80, "avgSpeed": 4,
            "kj": 20, "tss": 4, "completed": false, "isPb": false, "xp": 0, "newBadges": [],
            "filePath": "PRIVATE-FIT-PATH", "stravaActivityId": 987,
            "uploads": {"strava": {"uploadedAt": ms, "reference": "PRIVATE-UPLOAD-REFERENCE"}}, "curve": [180]
        })
    }

    #[test]
    fn bounds_ride_pages_and_hides_recording_paths_and_uploads() {
        let fixture = Fixture::new();
        let store = fixture.store();
        store.set("rides", &[sample_ride("latest", 300), sample_ride("middle", 200), sample_ride("first", 100)]).unwrap();
        let replies = exchange(
            &store,
            vec![
                call(1, "list_rides", json!({"fromMs": 100, "toMs": 300, "limit": 1})),
                call(2, "list_rides", json!({"fromMs": 100, "toMs": 300, "limit": 1, "offset": 1})),
                call(3, "get_ride", json!({"id": "middle"})),
                call(4, "list_rides", json!({"limit": 101})),
                call(5, "get_ride", json!({"id": "../activities"})),
            ],
        );
        assert_eq!(replies[1]["result"]["structuredContent"]["items"][0]["id"], "middle");
        assert_eq!(replies[1]["result"]["structuredContent"]["nextOffset"], 1);
        assert_eq!(replies[2]["result"]["structuredContent"]["items"][0]["id"], "first");
        assert!(replies[2]["result"]["structuredContent"]["nextOffset"].is_null());
        let detail = &replies[3]["result"]["structuredContent"];
        assert_eq!(detail["routeCompleted"], false);
        assert_eq!(detail["powerCurve"]["watts"][0], 180.0);
        for response in &replies[1..4] {
            let text = response.to_string();
            assert!(!text.contains("PRIVATE-") && !text.contains("stravaActivityId") && !text.contains("filePath"));
        }
        assert_eq!(replies[4]["result"]["isError"], true);
        assert_eq!(replies[5]["result"]["isError"], true);
    }

    #[test]
    fn creates_a_workout_and_rejects_an_invalid_step_without_adding_another_entry() {
        let fixture = Fixture::new();
        let store = fixture.store();
        let step = json!({"kind": "power", "durationS": 600, "from": 0.6, "to": 0.8, "cadence": 90});
        let mut invalid_step = step.clone();
        invalid_step["durationS"] = json!(0);
        let replies = exchange(&store, vec![call(1, "create_workout", json!({"name": "Tempo", "steps": [step]})), call(2, "create_workout", json!({"name": "Invalid", "steps": [invalid_step]}))]);
        let id = replies[1]["result"]["structuredContent"]["id"].as_str().unwrap();
        assert_eq!(replies[2]["result"]["isError"], true);
        assert_eq!(store.get::<Vec<String>>("workouts").unwrap(), vec![id.to_string()]);
        let reopened = exchange(&fixture.store(), vec![call(3, "get_workout", json!({"id": id}))]);
        assert_eq!(reopened[1]["result"]["structuredContent"]["name"], "Tempo");
        assert_eq!(reopened[1]["result"]["structuredContent"]["steps"][0]["cadence"], 90.0);
    }
}
