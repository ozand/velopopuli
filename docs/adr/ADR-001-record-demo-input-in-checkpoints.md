# ADR-001: Record simulated input in ride checkpoints

**Status**: Proposed

**Date**: 2026-12-17

**Authors**: Codex

**Supersedes**: None

## Context

The demo rider can supply telemetry on any route. A checkpoint may survive the
process that received that telemetry. Existing summaries contain no input source.

## Decision

Record whether the ride consumed any simulated telemetry. Carry that flag in
checkpoints and skip the activity export and personal metrics for flagged rides.
A ride that has already started with hardware uses hardware for the rest of the
ride, including after resuming and during sensor dropouts. The demo device is
removed when a session ends so the next ride starts without leftover simulation.

## Alternatives Considered

Route-based detection would confuse demo routes ridden with hardware with other
routes ridden in demo mode. Checking connected devices at finish would miss a
demo rider removed mid-ride or before restarting the app.

## Consequences

Demo rides remain usable and resumable. Old activity summaries still require
manual identification. Checkpoints gain one optional field.

## Test Contract

- Simulated telemetry is identified only when selected for the ride.
- A resumed demo ride writes no FIT file, history, profile, or bests.
- A legacy checkpoint still saves an ordinary ride.
- After a demo ride, a hardware ride survives a stale trainer signal without
  selecting fresh simulator data and can save when the signal returns.

## References

[Issue #1](https://github.com/ozand/velopopuli/issues/1)
