# ADR-002: Replay interrupted ride deletions

**Status**: Proposed

**Date**: 2026-12-17

**Authors**: Codex

**Supersedes**: None

## Context

The app stores the ride list and lifetime profile in separate files. The list is
capped at 1,000 rides, so it cannot be used to reconstruct the lifetime totals.

## Decision

Store the selected ride ID and adjusted profile before rewriting either file.
Use a profile-scoped file lock to coordinate readers and writers across instances.
Replay a pending deletion when opening that lock.
Subtract the selected ride's recorded contribution. Keep FIT files, earned
badges and route records. Older summaries lack the data to replay achievements.

## Alternatives Considered

Recalculating from history would lose older totals. Two independent writes could
fail halfway. Combining both existing files would require a wider migration.

## Consequences

Recovery can finish the same deletion repeatedly without double subtraction.
The app must finish recovery before accepting additional history changes.

## Test Contract

- Deleting one ride preserves another ride, older totals, and FIT files.
- Restarting after either individual write completes the same deletion once.

## References

[Issue #2](https://github.com/ozand/velopopuli/issues/2)
