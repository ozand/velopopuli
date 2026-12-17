# ADR-013: Render a single profiled pavement network at mapped junctions

**Status**: Accepted
**Date**: 2026-12-17
**Authors**: Codex
**Related**: ADR-003, ADR-008, ADR-012

## Context

The earlier Road Ride built a separate ribbon even on mapped pavement. At a turn that can interrupt the visual through street or place its approach on a different height. Neighboring pavement still drapes over the coarsely tessellated ground even after its longitudinal grade is smoothed.

## Decision

For Road Ride, retain mapped surface roads as part of the continuous network. Where a paved mapped surface confidently covers a route section, use that surface instead of drawing a second ribbon. Render ordinary pavement from its longitudinal profile and fit the terrain to it rather than inheriting the terrain triangles. Preserve the special-route mesh on bridges, tunnels, fords and unresolved stretches. Align the visual rider to the same pavement while keeping ride distance, GPS and fitness records on the existing route. Keep lane placement separate from painted markings. Use terrain data for the visual ribbon through mapping gaps and for nearby ground. If elevation tiles are unavailable, both use the same local estimate from the route elevations. Deck and bore grades are preserved.

## Alternatives Considered

Changing road colors or moving stripes cannot recover a through road when it has been cut at the route. Increasing the entire terrain grid's resolution would increase rendering cost and would still not define the junction's road surface.

## Consequences

Mapped paths and nearby streets can share junction geometry. Unmapped and grade-separated segments continue through the existing pipeline. Extra road-strip fitting is limited to the visible chunk and mapped ground roads.

## Test Contract

Cover through roads at an at-grade turn, path approach, mismatched levels at a shared pavement point, bridge/tunnel and offline fallback, and four-lane traffic-side placement. Compare local Windows captures at the reported stations.