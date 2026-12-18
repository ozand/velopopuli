# ADR-025 Preserve usable map coverage during interrupted loads

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-017, ADR-020, ADR-021, #120–125

## Context

An incomplete tile batch could discard an entire street network. Building outlines alone do not indicate surveyed height or justify a rural scene. Imports use independent route identifiers.

## Decision

Compare planned coordinates with successfully cached tile coordinates. Retain decoded results at the deadline, append missing tiles on subsequent loads, and protect existing coverage during a failed refresh. Keep detail progress independent. Use exact GPX identity to reuse compatible map data without aliasing route records. Expose actual coverage, refresh state and gaps to the ride UI. Use local urban evidence for conservative estimates.

## Consequences

The rider can start with partial map data. Absent geometry can remain visible as a gap until retry. Cached geometry and measured dimensions take priority over a degraded response. No track is published or modified.

## Alternatives Considered

Discarding a batch on one error loses usable streets. A name or bounding box alone can match different tracks. Treating every dense block as a tower breaks mixed neighbourhoods.

## Test Contract

Exercise success, a single failed tile, timeouts, an empty reply, missing-only retries, failed refresh and reimport. Compare a cold real GPX load with an injected one-tile failure and an urban/rural control.
