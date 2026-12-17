# ADR-015: Keep recorded roadside placement separate from map matching

**Status**: Accepted
**Date**: 2026-12-17
**Related**: ADR-013, #40

## Context

A rider on an outer lane can be closer to a parallel sidewalk centre. Moving the matched centreline toward that sidewalk can cause later width and surface matching to select the sidewalk again.

## Decision

Score compatible road and footway candidates using local pavement widths and continuity. Keep the matched street axis for geometry. Carry a measured signed one-way offset through duplicate removal and resampling, then use the existing visual rider offset for covered pavement only.

## Consequences

The matched route holds one extra scalar per sample. Its source GPX remains independent of rendering. Estimated widths from sparse tiles limit confidence and the displayed offset is bounded by the visible road edge.

## Alternatives Considered

Always preferring motor roads would erase separate cycleways and opposite-direction riverside paths. Shifting the route itself produced a sidewalk width on a matched street.

## Test Contract

- `resolves_parallel_footways_using_the_recorded_corridor` covers tag availability, direction, access, independent paths and order.
- `one_way_offset_follows_the_recording_without_moving_the_road` checks separation and curb clearance.
