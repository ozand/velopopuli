# ADR-023 Distinguish inferred rural detail from surveyed features

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-022, #108–112

## Context

A low-rise roadside cluster can lie outside the mapped settlement. A missing garden polygon or an unspecified building type leaves the verge empty. Some houses lack surveyed boundaries and entrances.

## Decision

Use bounded, deterministic placement from nearby map evidence. Retain the existing road and building geometry and surveyed openings. Permit short decorative fence sections with gaps along suitable residential frontages, never closed inferred parcels. Use local checks for parked vehicles and small fixtures. Keep these details render-only and independent of map fetching and GPX matching.

## Consequences

The scene can suggest occupancy, but inferred details do not describe individual property. Sparse evidence can still leave open ground. New geometry must fit the existing chunk and clearance budgets.

## Alternatives Considered

A uniform tree density would fill unrelated open fields. Automatically fencing every plot would obscure intersections and block access.

## Test Contract

Check rural and urban controls, open fields and intersections, gate clearance and repeated generation across chunk edges. Replay a recorded approach and compare street-level views.
