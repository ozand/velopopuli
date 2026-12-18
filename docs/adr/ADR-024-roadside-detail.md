# ADR-024 Use surveyed utility connectivity and local roadside detail

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-022, ADR-023, #114–118

## Context

A generic road material can hide a change to compacted ground. Existing map detail lacks overhead infrastructure. Vegetation and fences need local clearance and stable placement without extra per-frame work.

## Decision

Use the existing corridor request and versioning for optional mapped pole and overhead line evidence. Draw surveyed spans only between confirmed supports on the same mapped way. Where a low-rise rural approach has no utility evidence, allow short illustrative runs on one side of the same continuous road, with gaps at turns, obstructions and intersections. Keep these out of the survey cache. Share local mesh data between renderers. Use bounded grass, varied crowns, street surface detail and short illustrative frontage geometry without changing the GPX, grades or surveyed boundaries.

## Consequences

Old caches remain readable with fewer objects until refreshed. Missing support evidence on mapped lines leaves gaps. The two renderers share the extended road material atlas and its UV layout. Vegetation and estimated frontage placement are visual approximations.

## Alternatives Considered

Connecting arbitrary nearby poles could cross a street at the wrong level. Global texture changes could silently alter unrelated surfaces.

## Test Contract

Cover incomplete maps, visibility across chunks, clearance and material transitions. Replay a recorded approach with terrain and compare matched positions with street views. Check an urban control.
