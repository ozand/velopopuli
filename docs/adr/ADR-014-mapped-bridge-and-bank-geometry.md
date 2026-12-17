# ADR-014: Associate bridge outlines and river edges with local street geometry

**Status**: Accepted
**Date**: 2026-12-17
**Authors**: Codex
**Related**: ADR-013, #36, #37

## Context

Multiple road and tram lines can use one physical bridge. A nearby embankment may instead carry a street on dry land. Proximity alone cannot establish either relationship.

## Decision

Cache optional typed OSM lines with their layer in the existing way detail response. Match a common deck by outline and compatible level. Associate bank structures with the corresponding local water edge. Allow a conservative urban bank estimate only along a sustained sidewalk, street and river corridor. Explicit railing sections control gaps. A continuous elevated urban walkway can receive a generated guard if there is no mapped railing on that run. Source geometry stays independent of route and city names.

## Consequences

The renderer can distinguish waterways from dry retaining walls and separate adjacent bridges. Larger responses and extra geometry tests add processing cost. Old caches deserialize with an empty infrastructure list and refresh through the existing way-tag version check.

## Alternatives Considered

A fixed offset from the rider misplaces structures on bends and parallel roads. A single level for every nearby span merges distinct crossings.

## Test Contract

- `infrastructure_preserves_layers_and_rejects_open_outlines` checks parsing.
- `infrastructure_is_optional_in_cached_scenery` checks backward compatibility.
- `outline_unites_reversed_spans_without_concrete_between_traffic_and_tracks` checks common pavement, separate outlines and layers.
- `embedded_tracks_fill_the_approach_only_until_the_mapped_junction` checks the limit of the tram approach.
- `only_a_sustained_urban_sidewalk_on_the_dry_bank_qualifies` and `a_reversed_corner_keeps_its_railing_and_an_open_crossing` check bank selection, short contacts, rail sections and crossings.
