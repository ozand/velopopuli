# ADR-020 Keep surveyed road identity and reuse complete map responses

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-017, ADR-019, #80–91

## Context

A geometry-only road response loses node identity at crossings and distinct pedestrian and cycle surfaces. Concurrent requests disclose the same corridor to multiple providers. Repeated rides can share map work.

## Decision

Keep optional typed road details, member IDs and simple turn evidence beside the mapped geometry. Treat missing data conservatively. Refresh the way query version and retain offline compatibility. Use sequential bounded provider selection. Reuse complete, fresh matching corridor requests across rides within a bounded local cache. Keep historical inspection separate from ride data.

## Consequences

More metadata is retained near the rider. The recorded GPX stays authoritative and unchanged. Terrain height remains independent of surface condition. Cache hits depend on matching coverage and query identity.

## Alternatives Considered

A full routing graph is unnecessary for local transitions. Proximity alone connects unconnected streets. A shared response without checking coverage could silently lose detail.

## Test Contract

Exercise connected and disconnected transitions, access overrides, missing tags and incomplete or stale cache records. Check the visible ride against a recorded track and inspect the generated street detail.
