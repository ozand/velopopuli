# ADR-021 Separate surveyed building use from derived neighbourhood scale

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-016, ADR-018, #93–100

## Context

An untyped outline could become a tower by chance. Cached sizes outlive estimator changes. Village streets can also contain real apartment blocks. Old caches lack building use.

## Decision

Retain a compact building use with footprints. Re-evaluate only unmeasured estimates, keeping surveyed levels and metres. Use local mapped evidence at preparation time and keep derived neighbourhood estimates out of the survey cache. Apply low-rise detailing to suitable forms. Improve frontage only where OSM supplies evidence.

## Consequences

Old estimates can be corrected offline. Lost type information needs a fresh response for exact recovery. Explicit dimensions and roof attributes take precedence. No new dependency or per-frame map lookup is required.

## Alternatives Considered

Capping every building in a village loses genuine apartments. A position hash is unsuitable evidence of height. A predictive service would add cost and privacy exposure.

## Test Contract

Cover mixed building sizes, isolated outliers, legacy caches and repeated preparation in different orders. Check roofs, facades and openings with synthetic geometry and a recorded ride.
