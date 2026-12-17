# ADR-018 Share local ground grades and retain facade material identity

**Status**: Accepted
**Date**: 2026-12-18
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-013, ADR-017, #48, #61–65

## Context

Separate road profiles and gap terrain can disagree where a rider crosses a narrow verge. A palette colour cannot identify a facade material after import.

## Decision

Use adjacent at-grade street surfaces as the local reference at pavement transitions. Keep bridge, tunnel and ford profiles independent. Retain optional material identity in building cache format 6 and keep older entries usable until refresh. Use local procedural detail and existing mesh resources.

## Consequences

The visible grade can differ from training elevation. Untagged facades keep their existing appearance. No new external asset service is required.

## Alternatives Considered

Smoothing just the rider leaves the visible edge discontinuous. Levelling the entire landscape removes real slopes.

## Test Contract

Exercise transitions in both directions, separated crossings, sloped terrain, old caches and material rendering. Compare actual route samples and generated geometry with available street imagery.
