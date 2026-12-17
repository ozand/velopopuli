# ADR-006: Preserve cycling semantics in cached map data

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex

## Context

Issue #9 requires cycleways, footways and steps to remain distinguishable through map decoding and scene preparation, including saved scenery.

## Decision

Retain factual road classes and mapped bicycle metadata in the existing scenery dataset. Version changed cache semantics using the existing refresh mechanism. Unknown tags stay unknown.

## Alternatives Considered

A separate cycleway service would duplicate geometry and matching already provided by OSM.

## Consequences

The scene can prefer the appropriate mapped facility when evidence supports it. Cache refresh and cases where tags are absent require verification.

## Test Contract

| Claim | Verification | Status |
| --- | --- | --- |
| Dedicated cycleway, footway and steps remain distinct | `vector_tiles::shortbread_keeps_cycleways_steps_and_footways_distinct` | Passing |
| Route uses the dedicated cycleway's width and surface | `scenery::rides_the_separate_cycleway_instead_of_the_parallel_road` | Passing |
| Lane markings follow the mapped side and require explicit evidence | `scenery::only_paints_explicit_cycle_lanes_and_keeps_osm_side_when_reversed` | Passing |
