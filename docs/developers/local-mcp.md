# Local MCP for training data

Configure a local MCP client to launch the installed VeloPopuli executable with `--mcp` over stdio. The desktop app can stay open. This example uses the `mcpServers` configuration format supported by some clients.

```json
{
  "mcpServers": {
    "velopopuli": {
      "command": "C:\\Program Files\\VeloPopuli\\velopopuli.exe",
      "args": ["--mcp"]
    }
  }
}
```

Update the executable path to match your installation. The server uses the same profile directory as the desktop app. For a portable or test profile, set `VP_DATA_DIR` to the same absolute directory for both processes.

The configured client can read training summaries and create workouts in this profile. It receives training fields only, including power, heart rate and cadence when recorded. It determines how to handle the data it receives. The interface uses local stdio and has no HTTP endpoint.

## Available tools

| Tool | Arguments |
| --- | --- |
| `list_rides` | Optional `fromMs`, `toMs`, `offset`, `limit` |
| `get_ride` | Recorded ride `id` |
| `list_workouts` | Optional `offset`, `limit` |
| `get_workout` | Workout `id` |
| `create_workout` | `name`, optional `description`, and `steps` |


Date filters are UTC Unix milliseconds. `fromMs` is inclusive and `toMs` is exclusive. Lists default to 50 items, with a maximum of 100. Use `nextOffset` for the next page. It is `null` at the end.

Each step has `kind`, `durationS`, `from`, `to` and optional `cadence` in RPM. For `power`, `from` and `to` are fractions of FTP. Equal targets hold steady. For `free` and `max`, both targets are zero.

Example `create_workout` arguments:

```json
{
  "name": "Tempo 30 min",
  "steps": [
    {"kind": "power", "durationS": 600, "from": 0.45, "to": 0.70},
    {"kind": "power", "durationS": 900, "from": 0.80, "to": 0.80, "cadence": 90},
    {"kind": "power", "durationS": 300, "from": 0.65, "to": 0.45}
  ]
}
```

A successful call returns the saved workout's `id`. The workout appears in Workouts and in the ride setup picker. Select **Export .zwo** on its card and choose where to save it.
