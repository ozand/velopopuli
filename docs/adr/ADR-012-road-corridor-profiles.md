# ADR-012: Use corridor profiles for roads on the terrain

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex
**Related**: ADR-003, ADR-007, ADR-011

## Context

The recorded road is based on a recorded or terrain profile, but neighboring pavement can follow short terrain bumps. The terrain under nearby roads is currently pinned to heights recomputed point by point. Coarse elevation grids and divergent road and ground profiles can leave shelves or waves.

## Decision

Sample the surrounding ground across roads and use a longitudinal profile along connected neighboring ways. Grade the roadbed and drape the pavement on the resulting terrain. Reconcile open portions of a matched route with representative ground elevations, keeping bridges, tunnels, fords and junction level constraints. Keep race behavior and store formats compatible.

## Alternatives Considered

Sampling only at the center preserves local elevation spikes. Averaging the whole ride would lose sustained grades and different levels at crossings.

## Consequences

The desktop and native views use the same chunk meshes. Map elevation remains approximate. A bridge and a path which happens to cross it continue to use separate vertical levels.

## Test Contract

Verify a narrow bump on flat terrain, a steady grade and bridge preservation. Compare local route screenshots on the normal Windows smoke path.