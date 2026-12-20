# Releasing

Releases are built by CI from a version tag. Nothing is built or uploaded by hand.

## Versions

Versions are `MAJOR.MINOR.PATCH` (0.3.10, say). A tag with a suffix, such as `v0.4.0-rc.1`, makes a pre-release; a plain tag becomes the latest release.

The version is written in these places, which must all agree:

| File | Field |
|---|---|
| `package.json` | `version` |
| `package-lock.json` | the two `version` fields at the top |
| `src-tauri/tauri.conf.json` | `version` (the installers' version, and what the Arch job reads) |
| `src-tauri/Cargo.toml`, `crates/core/Cargo.toml`, `crates/relay/Cargo.toml` | `version` |
| `Cargo.lock` | the three workspace crates (`cargo check` updates them) |
| `packaging/arch/PKGBUILD` | `pkgver` |
| `HANDOFF.md` | the heading of §2 |

## Release candidates

A new minor version (0.4.0, say) goes out first as numbered **release candidates**: `v0.4.0-rc.1`, `v0.4.0-rc.2` and so on, each a full set of installers that anyone can try. Only when everything planned for the version is in and has been tried is the plain `v0.4.0` tagged. Patch releases (0.3.11) can skip straight to the full release.

- **The files keep the plain version.** Every file in the table below says `0.4.0`, from the first candidate to the full release: Windows installers can't carry a suffix like `-rc.1`. Only the tag says which candidate it is.
- **The app knows which candidate it is.** CI builds a tagged release with `VP_RELEASE_VERSION` set from the tag, and the app reports that (`0.4.0-rc.2`) in diagnostics and bug reports. Any other build reports the crate version.
- **The tag has to match.** CI stops a release whose tag, without its suffix, isn't the version in `tauri.conf.json`.
- **Pre-releases are hand-installed.** GitHub marks them as pre-releases. Testers download each candidate from its release page. Stable installations check the latest full release.
- **What's in it** is tracked by the [milestone](https://github.com/pepperstm/velopopuli/milestones) for the version. When the milestone's issues are all closed, it's ready for the full release.

To make a candidate, follow the steps below: the first candidate bumps the version to 0.4.0 and writes the release notes; later candidates need no new version bump, only any notes updates, and every one is tagged on `main`:

```bash
git switch main && git pull
git tag -a v0.4.0-rc.1 -m "VeloPopuli 0.4.0, release candidate 1"
git push origin v0.4.0-rc.1
```

The full release is then tagged `v0.4.0` on `main` once the last candidate has been tried and nothing else is needed.

## Making a release

1. **Branch** `release/vX.Y.Z` from an up-to-date `main`. (Only for the first release candidate or a patch release; the version is already bumped for later candidates and the full release.)
2. **Bump the version** with `node packaging/release-version.mjs X.Y.Z --write` and update the status heading in `HANDOFF.md`. The tag build checks every package's version.
3. **Write the release notes** in [`packaging/RELEASE_NOTES.md`](../../packaging/RELEASE_NOTES.md): rewrite *What's new* for this version in plain words, thanking contributors and reporters by their GitHub names. The rest (downloads, first launch on each system) changes only when that does. This file is the release's description on GitHub.
4. **Open a pull request**, let CI pass, and squash-merge it ("Release vX.Y.Z (#N)").
5. **Tag** the merge commit and push the tag:

   ```bash
   git switch main && git pull
   git tag -a vX.Y.Z -m "VeloPopuli X.Y.Z"
   git push origin vX.Y.Z
   ```

6. CI builds everything again from the tag, and its **Publish release** job makes the GitHub Release (below). The repository has immutable releases turned on, so the job makes the release as a draft, uploads every file, and only then publishes it; once published, its files and tag can't change. A release that fails partway stays a draft and can be deleted, but a tag that was published can't be used again: fix the problem and tag the next candidate or patch version. It takes about 15 minutes. If a macOS job is cancelled because no runner picked it up, re-run the failed jobs: `gh run rerun <run id> --failed`.
7. **Check the release page**: every file is there, the notes read right, and the download links on the website point at the new version.

### What the release contains

The `release` job in [`build.yml`](../../.github/workflows/build.yml) collects the `app` and `arch` jobs' artifacts:

| File | For |
|---|---|
| `VeloPopuli_X.Y.Z_universal.dmg` | macOS, Apple silicon and Intel |
| `VeloPopuli_X.Y.Z_x64_en-US.msi`, `VeloPopuli_X.Y.Z_x64-setup.exe` | Windows |
| `VeloPopuli_X.Y.Z_amd64.deb`, `VeloPopuli_X.Y.Z_amd64.AppImage` | Linux |
| `latest.json`, `*.sig`, `VeloPopuli.app.tar.gz` | In-app updates for the fork's Stable releases |
| `velopopuli-bin-X.Y.Z-1-x86_64.pkg.tar.zst`, `PKGBUILD` | Arch Linux |
| `velopopuli-relay-macos-arm64`, `-linux-x86_64`, `-windows-x86_64.exe` | The group-ride relay |
| `SHA256SUMS.txt` | Checksums of all of the above |

### The relay image

The `relay-image` job builds the relay as a container image from [`packaging/relay.Dockerfile`](../../packaging/relay.Dockerfile): a static (musl) binary in a distroless image, run as an unprivileged user, about 3 MB. Every run checks that it builds for `linux/amd64`. A version tag also builds `linux/arm64` and pushes both to `ghcr.io/pepperstm/velopopuli-relay`:

| Tag | Moves with |
|---|---|
| `0.4.0`, `0.4.0-rc.3` | That version only |
| `latest` | Full releases only, so hosts on `latest` never get a release candidate |
| `next` | Every release, release candidates included |

The job alone has `packages: write`, through `GITHUB_TOKEN`. The package must be **public** to be pulled without logging in: after the very first push, set it under the package's settings on GitHub → *Change visibility*. Building the image locally:

```bash
docker build -f packaging/relay.Dockerfile -t velopopuli-relay .
docker run --rm -p 47800:47800 velopopuli-relay
```

### In-app updates for the fork

In [ozand/velopopuli](https://github.com/ozand/velopopuli), install the first Stable release with the updater by hand. Use a release version higher than existing installer builds so Windows can upgrade in place. After that, use **Settings → About → Check for updates**, or leave the startup check on. When a new release is available, choose **Update and restart** after finishing your ride. The supported packages are Windows MSI and NSIS, the macOS app installed in Applications, and the Linux AppImage in a writable location. Debian and Arch users update through their package workflow.

Before tagging the first Stable release, generate one [Tauri updater key pair](https://v2.tauri.app/plugin/updater/#signing-updates) outside the checkout and store an encrypted backup. In GitHub Actions settings for the fork, set the repository variable `TAURI_SIGNING_PUBLIC_KEY` to the contents of the public key file. Set the repository secret `TAURI_SIGNING_PRIVATE_KEY` to the contents of the private key file and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` to its password if used. Keep the same key for the releases installed by existing users.

The tag must point to a commit on `main`. CI builds and signs the installers and places the signatures and `latest.json` in the same draft release as the installers. The manifest generator requires both Windows installers, the AppImage and the universal macOS archive before release publication. The app checks [the Stable manifest](https://github.com/ozand/velopopuli/releases/latest/download/latest.json) and Tauri verifies the download and its signed version against the manifest and the embedded key before installation.

To verify rollout, install the first signed release on each supported package type, publish a newer version from the same key, and check version, notes, installation and restart. Confirm **Later** keeps the current version and that an update cannot restart the app during a ride.

### Signing

- **macOS** builds are ad-hoc signed (`signingIdentity: "-"`, hardened runtime off), not notarised. The first launch needs *Open Anyway* in System Settings → Privacy & Security. A Developer ID certificate and notarisation would remove that.
- **Windows** builds lack Authenticode signing, so SmartScreen can warn even when Tauri verifies the update signature.
- **Linux:** the binary is built on Ubuntu 22.04 (glibc 2.35), so it runs on that and anything newer, Arch included.

The release notes explain each first launch to riders.

## After a release

### The wiki

The user's manual is the [GitHub wiki](https://github.com/pepperstm/velopopuli/wiki). Its pages are kept in this repository under [`docs/wiki`](../wiki), so they're reviewed with the code they describe, and copied to the wiki repository after the pull request merges:

```bash
git clone https://github.com/pepperstm/velopopuli.wiki.git /tmp/wiki
cp docs/wiki/*.md /tmp/wiki/
cd /tmp/wiki && git add -A && git commit -m "…" && git push
```

Pictures are linked from `main` (`https://raw.githubusercontent.com/pepperstm/velopopuli/main/docs/images/…`), so push the wiki only after the change that adds them has merged.

The wiki is written for riders: what to press and what happens, with no code. How things work inside belongs in these developer pages.

### The website

[velopopuli.com](https://velopopuli.com) is a static site kept outside this repository, uploaded by the maintainer. After a release its download links and version numbers are updated, and any new feature added to the feature list and the FAQ.

### The README

The README's **status table** says what has been tried with real hardware and what hasn't. Keep it honest: say what was checked and how, and mark anything only run in the smoke harness or with the demo rider as such.

## Hotfixes

A fix for a release goes to `main` like any change, then out as the next patch version (0.3.11 after 0.3.10). There are no release branches to maintain.
