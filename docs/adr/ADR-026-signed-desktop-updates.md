# ADR-026: Publish signed desktop updates through the fork's GitHub Releases

**Status**: Proposed
**Date**: 2026-12-20
**Related**: [#130](https://github.com/ozand/velopopuli/issues/130)

## Context

CI already builds installers from version tags. The AppImage pipeline embeds upstream release metadata, and current installations have no way to discover a signed update from the fork. Restarting during a ride could interrupt recording or saving.

## Decision

Build Stable tags in the fork with Tauri Updater and a configured signing key. Publish the complete manifest and the exact signed artifacts in the same GitHub Release. Use the existing release-candidate tags for separately downloadable beta installers. The native app requires explicit installation and serializes it with ride start and save operations. Linux in-app updates apply to AppImages.

## Alternatives considered

- AppImageUpdate handles Linux only and the existing repack would invalidate a Tauri signature.
- A custom update service would add deployment and maintenance for a feed GitHub already hosts.
- Automatic beta upgrades require a separate release feed and an installer version strategy for Windows release candidates.

## Consequences

GitHub hosts the installations and the Stable feed. Maintainers must protect and back up the signing key. Existing installations require the first updater-enabled release to be installed manually. OS signing and notarization have separate requirements.

## Test contract

| Claim | Verification |
| --- | --- |
| Stable artifacts are complete and signed | Manifest tests reject missing artifacts or signatures |
| Ride operations exclude installation | Native update guard test and desktop smoke during a ride |
| The updater can install on each platform | Install a signed baseline and update it to a newer signed release |
