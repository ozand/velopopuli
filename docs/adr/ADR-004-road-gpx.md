# ADR-004: Inspect recording gaps before importing a repaired route

**Status**: Proposed
**Date**: 2026-12-17
**Authors**: Codex
**Supersedes**: None

## Context

The current importer flattens track points and interpolates across missing recorded stretches.

## Decision

Inspect the selected GPX before writing a library entry. Ordinary files use the existing import flow. Flag discontinuities in timed track samples and sizable gaps between explicit GPX track segments. Validate repair endpoints before preview and again before import. Save repaired geometry only after explicit acceptance and leave the selected source file intact.

## Alternatives Considered

Silently joining the whole track or automatically rerouting parts would hide source defects and may change rides unexpectedly.

## Consequences

The existing app entry points and renderers can be reused. Each path needs a focused test for degraded data or service availability. The rollout stays within the desktop application.

## Test Contract

| Claim | Verification | Status |
| --- | --- | --- |
| Explicitly disconnected track segments are flagged even without comparable timestamps | `gpx::recording::tests::splits_explicitly_disconnected_segments_even_without_ordered_timestamps` | Automated |
| A recording gap breaks the preview | `gpx::recording::tests::splits_the_preview_at_a_timed_recording_gap` | Automated |
| Ordinary files keep the import flow | `gpx::recording::tests::skips_normal_rides_and_untimed_plans` | Automated |
| Repairs have endpoints near the recording and leave the source data intact | `gpx::recording::tests::only_a_complete_repair_with_matching_endpoints_can_be_imported` | Automated |
