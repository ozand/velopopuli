# ADR-011: Apply OSM carriageway detail to nearby road strips

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex
**Related**: ADR-003, ADR-008

## Context

Shortbread provides adjacent road geometry but omits lane count and mapped width. The existing Overpass import requests details close to the route center, missing divided streets across a verge and cycleway.

## Decision

Include major and residential roads within a bounded 65 m corridor of the existing Overpass road-tag query. Match nearby vector ways to the closest aligned, class-compatible tagged geometry using a short tolerance. Preserve explicit width and use the existing width estimate for tagged lane counts. Draw modeled separators for known lanes in Road Ride, with an explicit unmarked tag taking precedence. Refresh the road-tag version through the existing cache path.

## Alternatives Considered

Querying the whole scenery area would add requests and much more geometry for roads rarely visible beside the rider. Global class estimates lose differences between adjacent carriageways.

## Consequences

The extra tag detail stays part of the existing map request. Older or offline caches retain class widths. Marking geometry is shared by the existing renderers; its lane spacing reflects the available mapped data.

## Test Contract

Parallel lanes, differing widths, unmarked controls, carriageway transitions and cache fallback use deterministic fixtures. Visually check the nearby lanes on an overhead view.
