# ADR-010: Serve workout MCP over desktop stdio

**Status**: Proposed

**Date**: 2026-12-17

**Authors**: Codex

**Supersedes**: None

## Context

A local client needs read access to activity summaries and a way to create a workout in the library used by the desktop app. The workout index and individual records are JSON files.

## Decision

Run MCP over redirected stdio in the installed executable when launched with `--mcp`. Project explicit response fields from saved records. Create workouts through the shared library and coordinate both processes with the same file lock. Export ZWO from the desktop file dialog.

## Alternatives Considered

A local HTTP server would add a listening service and an authentication boundary. A separate library would require sync or manual import. A Windows probe confirmed that the installed executable type can inherit redirected standard streams.

## Consequences

The client must be configured for the local executable. Both processes can use the existing profile and workout format. The Workouts screen refreshes while visible to pick up external creates.

## Test Contract

- A spawned process negotiates stdio and reads bounded, sanitized data.
- Invalid or concurrent creates preserve the existing library.
- The Workouts UI sees the saved result and ZWO round-trips the supported steps.

## References

[Issue #12](https://github.com/ozand/velopopuli/issues/12)
