# ADR-019 Preserve GPX source and derive the visible ride and water surfaces

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-015, ADR-017, #67–72

## Context

The same recorded line can yield different visual paths when lanes split. Raw GPX inspection misses changes introduced by matching and placement. Local water samples inherit terrain noise and can extend beyond surveyed banks.

## Decision

Store the source GPX and an optional normalization preference per route. Existing routes default to automatic matching. Original mode preserves recorded geometry and bicycle mode favours compatible cycling infrastructure under ambiguity. Derive a ride from the source once per preparation. Compute diagnostics on the displayed line and keep them advisory. Reuse shared water levels across chunks and respect surveyed banks.

## Consequences

Changing the mode is reversible. Cached map detail stays associated with the source route. Diagnostics can flag legitimate manoeuvres. Missing elevation or hydraulic information limits precision.

## Alternatives Considered

Overwriting the recording loses evidence. Filtering only GPS leaves rendering offsets untouched. Flattening a whole map to one water level joins independent bodies.

## Test Contract

Exercise import and reload, noisy parallel paths and real departures, lane splits in both directions, discontinuity detection, river profiles, shore clipping and chunk seams. Compare against a local ride and nearby panoramas.
