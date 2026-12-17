# ADR-003: Share matched road geometry in Road Ride

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex
**Supersedes**: None

## Context

The separate route ribbon can disagree with the surrounding mapped road in width, position and height. Existing Rust meshes feed both renderers.

## Decision

Keep Closed Race as the default. Road Ride uses continuous OSM way matches for supported sections, then derives route metrics, ground and join geometry from the resulting center line. Require distance, heading and sequence continuity before using a map match. Keep fallback GPX geometry for unsupported sections. Keep pavement classification independent of water crossings. Remapped solo Road Rides keep personal bests per profile and omit connector segments and imported ghosts measured on the original course. Checkpoints include an optional profile signature to prevent resuming on shifted geometry. Riders can still save the samples already recorded.

## Alternatives Considered

Using a raster basemap or hiding fences alone leaves the discontinuity.

## Consequences

The existing app entry points and renderers can be reused. Each path needs a focused test for degraded data or service availability. The rollout stays within the desktop application.

## Test Contract

| Claim | Verification | Status |
| --- | --- | --- |
| Share matched road geometry in Road Ride | Continuity, parallel-way, profile and water-crossing fixtures. | Pending |
