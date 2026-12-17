# ADR-017 Retain typed OSM detail and track route coverage separately

**Status**: Accepted
**Date**: 2026-12-17
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-016, #52–59

## Context

OSM objects can lack tags even when a query completes. Older caches lose useful attributes. Tile geometry and local detail are fetched independently.

## Decision

Keep optional building appearance, parts and courtyard data with footprints. Store road attributes, cycling membership and mapped street objects with scenery. Refresh older formats without discarding offline data. Report completed stretches separately from availability of height and level tags. Use bounded corridor requests and generate geometry locally per chunk.

## Consequences

Cache entries grow. Absent tags retain procedural defaults. A failed request must leave good data usable. No external renderer, assets or new dependency is required.

## Alternatives Considered

Raw replies in the render loop repeat parsing and increase latency. An external scene engine would duplicate the existing terrain and mesh pipeline.

## Test Contract

Verify legacy cache reads, partial retries, feature imports and geometry with deterministic fixtures. Compare application frames at recorded route stations with available panoramas.
