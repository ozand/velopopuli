# ADR-005: Keep bicycle basemap selection in the route planner

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex
**Supersedes**: None

## Context

Riders benefit from cycle infrastructure during planning. The base raster is independent of route geometry and overlays.

## Decision

Keep the Standard layer as the default and swap only the raster base layer of the existing Leaflet map when a rider selects CyclOSM. Use the CyclOSM raster tiles hosted by OpenStreetMap France for the public, free desktop planner. Request tiles only while the rider selects this layer and only for the current map view. The packaged WebView permits images from the single documented HTTPS tile host used by the planner. Keep both attribution links visible on the active map.

## Alternatives Considered

Creating another Leaflet map for the cycling basemap would recreate state and complicate map interactions.

## Consequences

The existing app entry points and renderers can be reused. Each path needs a focused test for degraded data or service availability. The rollout stays within the desktop application.

## Test Contract

| Claim | Verification | Status |
| --- | --- | --- |
| Keep bicycle basemap selection in the route planner | Switch with active route and waypoint overlays, then simulate CyclOSM tile failure and switch back. | Passed with mocked tiles and routing in Chromium |

## References

- [CyclOSM tile service](https://www.cyclosm.org/)
- [OpenStreetMap France usage policy](https://www.openstreetmap.fr/usage/)
- [OpenStreetMap France attribution and license](https://www.openstreetmap.fr/open-data/)
