# ADR-008: Keep urban street detail separate from route geometry

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex
**Related**: ADR-003, ADR-006

## Context

The same mapped 7 m street currently looks like a path when its lane count, sidewalk tags, and traffic direction are unavailable to scene generation. The original route centre continues to drive the distance, GPS, and gradient.

## Decision

Cache explicit lane markings, lane count, direction, and sidewalk attributes with the matched OSM way. Use them to draw the street and a lateral rider position in Road Ride. Traffic side is a per-ride choice, right by default, since the current map response does not establish a country's traffic rules. Keep the centre line for route progression and export, and leave the racer centered where road evidence is insufficient. Render attached sidewalks from explicit side tags and use the separately mapped geometry when present.

## Alternatives Considered

Assuming that every two-lane road is painted would turn an estimate into a visible map feature. Replacing the race trajectory with the displayed lane would change distances and records.

## Consequences

Old caches retain their current geometry until their existing road-tag refresh succeeds. Road Ride adds a shared visual offset to both renderers. Tests must cover direction reversal, unmarked streets and intersection openings.

## Test Contract

| Claim | Verification | Status |
| --- | --- | --- |
| Road metadata drives lane and sidewalk detail | Tagged, unmarked, separate-sidewalk and junction fixtures | Pending |
| Traffic side affects rider placement only | Right/left and reversed-route fixtures | Pending |
