# ADR-009: Decode signed waterline layers in Shortbread

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex

## Context

Shortbread sends the linked OSM culvert as a stream at layer -1 with a false tunnel flag. The renderer only reads the flag.

## Decision

Recognize signed numeric attributes and suppress negative-layer streams unless they are carried on a bridge. Refresh the scenery cache using the existing compatible-cache fallback. Keep normal surface waterways and the existing tunnel filter.

## Consequences

The visible line agrees with typical OSM culvert tagging. An unusually tagged open stream below layer zero may also be omitted; ordinary open water uses layer zero. This reuses the tile request and adds no Overpass dependency.

## Test Contract

Signed negative stream, surface stream, bridge and tunnel fixtures exercise decode and filtering.
