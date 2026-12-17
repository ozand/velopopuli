# ADR-016 Preserve OSM building dimensions across partial refreshes

**Status**: Accepted
**Date**: 2026-12-17
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-005, #49, #50

## Context

Converting storeys to metres loses the number of window rows. A failed request on a long route can discard earlier replies and leave estimates cached for two weeks.

## Decision

Cache version 4 keeps optional mapped storeys and a marker for explicit metric height alongside the resolved height. Use mapped storeys for facade rows when they fit the physical envelope. Keep legacy entries readable offline and eligible for refresh. Retain completed stretches on failure, merge matching footprints without downgrading known dimensions and retry incomplete coverage on a later load within a bounded request budget.

## Consequences

Cache entries grow slightly. Prior versions cannot reconstruct lost tags until a refresh. All network work stays outside the rendering loop.

## Alternatives Considered

Inferring extra floors from footprint shape cannot recover recorded storeys. Retrying the whole route from the start can starve the final stretches.

## Test Contract

Run the workspace tests for building facade rows, tile tags, legacy cache reads, partial coverage and recovery. Replay identical footprints with and without mapped dimensions.
