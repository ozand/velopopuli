# ADR-022 Separate mapped enclosures from residential planting

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-021, #102–106

## Context

Some mapped neighbourhoods contain hundreds of home outlines but no individual tree records. Existing fence geometry loses material and height. Parcel limits and entrances cannot be recovered reliably from outlines alone.

## Decision

Retain optional fence attributes and opening endpoints from the road corridor. Keep older boundary records readable. Generate bounded low-rise detail locally on existing geometry using deterministic placement. Give surveyed features, access and clearance priority over estimated planting. Do not persist inferred gardens or architectural finishes as survey data.

## Consequences

The scene can suggest inhabited gardens without requiring a request during rendering. Missing attributes still limit visual fidelity. Older caches can render before a detail refresh.

## Alternatives Considered

Drawing a fence around each outline would invent property lines and close entrances. A full cadastral reconstruction is unnecessary for street-level rendering.

## Test Contract

Cover legacy and tagged boundaries, access clearance, stable placement, vegetation density, facade limits, and before/after views on a recorded route.
