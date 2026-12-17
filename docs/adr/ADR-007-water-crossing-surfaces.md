# ADR-007: Keep water crossings independent of road surfaces

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex
**Supersedes**: None

## Context

Vector tiles store bridge and tunnel lines separately from ground roads. A bridge classified as part of the ridden route can therefore lose its road class when detailed road tags are unavailable. The nearby-road Overpass query does not currently request mapped ford nodes.

## Decision

Use the matched structure's road class as a fallback for width and surface. Leave the geometry and explicit surface tags authoritative for their respective roles. Query and cache ford positions alongside the existing road tags. Only apply the ford dip to suitable open trail, with existing stream inference as a fallback. A water intersection by itself supplies no paved-road surface or bridge classification.

## Alternatives Considered

Adding all structure lines to the ground-road list would make them render twice and conflict with bridge and tunnel meshing. Removing inferred trail fords would regress their offline rendering.

## Consequences

The scene retains paved bridge decks when Overpass detail is unavailable. The cache refreshes its road tags to obtain ford positions, and older caches can still be read. An explicit ford represented by a short way is positioned at the middle of its geometry because the existing ride model uses one crossing point.

## Test Contract

| Claim | Verification | Status |
| --- | --- | --- |
| The road class survives a long mapped bridge without detailed tags | `scenery::paved_water_crossings_keep_the_road_surface` | Passing |
| Explicit ford tags affect suitable trails and preserve paved roads | `scenery::mapped_ford_nodes_and_ways_are_used_on_trails` | Passing |
