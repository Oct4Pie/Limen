# Releasing

This page describes how GitHub release drafts are built. Publishing a draft
is a separate maintainer action.

## Release policy

Commit and pull-request checks run formatting, Clippy, CPU tests, guest policy
tests, native view checks and dependency advisories. They do not build a Linux
distribution, sign code or create releases.

The Release workflow accepts existing tags:

| Tag | Channel | GitHub release |
| --- | --- | --- |
| `v0.2.0-alpha.1` | Alpha | Draft prerelease |
| `v0.2.0-beta.1` | Beta | Draft prerelease |
| `v0.2.0` | Stable | Draft normal release |

Versions use [SemVer precedence](https://semver.org/): alpha.10 follows alpha.2,
beta follows alpha, and the stable version follows its prereleases. Leading
zeroes, other prerelease names and build metadata are rejected. A manual run
requires an existing Alpha tag at the selected commit. Create a new tag after a
failed build; do not move tags or replace published assets.

Configure a ruleset denying tag updates and deletions for `v*`. Require reviewed
changes to workflow files. Do not grant release write access to pull-request
jobs. All external actions are pinned to reviewed commit SHAs.

## GitHub settings and credentials

Create an environment named `release` with at least one required reviewer,
prevent self-review where another reviewer is available, and disable
administrator bypass. Allow `v*` tags. If using manual Alpha runs from a branch,
allow only a protected release branch too; the manual tag must resolve to its
checked-out commit. Environment protections are settings, not YAML.

Store these secrets only in that environment:

- `LIMEN_RUNTIME_MANIFEST_SIGNING_KEY`
- `LIMEN_UPDATE_SIGNING_KEY`
- `LIMEN_DEVELOPER_ID_P12`
- `LIMEN_DEVELOPER_ID_PASSWORD`
- `LIMEN_NOTARY_KEY_P8`
- `LIMEN_NOTARY_KEY_ID`
- `LIMEN_NOTARY_ISSUER_ID`
- `LIMEN_MSC_SDK_URL`

Use independent Ed25519 runtime and update keys. The runtime seed uses the
existing manifest tool's base64 32-byte format. P12 and P8 files are base64
encoded before being entered as secrets. The P8 key belongs to App Store
Connect; use its Key ID and Issuer ID. Do not supply Apple ID passwords.

Create these repository variables:

- `LIMEN_RUNTIME_MANIFEST_PUBLIC_KEY`
- `LIMEN_RUNTIME_MANIFEST_KEY_ID`
- `LIMEN_UPDATE_PUBLIC_KEY`
- `LIMEN_UPDATE_KEY_ID`
- `LIMEN_CODESIGN_IDENTITY`
- `LIMEN_MSC_SDK_SHA256`
- `LIMEN_RELEASE_INPUTS_URL`
- `LIMEN_RELEASE_INPUTS_SHA256`

Public keys are base64, not filesystem paths. Set the signing identity to the
imported Developer ID Application certificate's 40-digit SHA-1 fingerprint,
so personal certificate labels do not appear in environment logs. The runtime and update
public keys must match the respective signing seeds.

The release Mac can hold the SDK instead: put the normalized SDK directory on
it, set `LIMEN_MSC_SDK_DIR` to that directory in the runner's `.env` and the
repository variable `LIMEN_MSC_SDK_ON_RUNNER` to `true`. The URL secret and its
SHA-256 variable are then not needed; the same verifier checks the directory.

Otherwise the converter URL must provide a private, access-controlled HTTPS download
(for example, a short-lived signed object URL). Its SHA-256 pins the complete
normalized SDK tar.gz. Archive members are rooted directly at the SDK directory,
including `LICENSE-EA1844.txt`, `bin/`, `lib/`, `include/` and `docs/`.
The SDK verifier then checks every pinned file, both library slices and Apple's
signature. Never cache or upload the SDK. The accepted converter library is
unchanged, unthinned and retains Apple's signature. EA1844 §§2A–2E cover
service-provider use on Apple hardware, shader-conversion distribution and
the prohibition on modifying the library; review the SDK's bundled licence
before provisioning GitHub as a service provider.

The temporary signing keychain is added to the runner's search list and removed
in an always-run cleanup step, which restores the original list. API credentials
are deleted with it. The release Mac's job hooks then delete the workspace and
any keychain left in it.

## Release Mac

The Linux runtime and the macOS app are built on one self-hosted Apple-silicon
Mac. Planning, runtime reuse and the draft release stay on GitHub-hosted
runners. Register the Mac as a repository runner with the default labels and
`limen-release`; only the `runtime` and `app` jobs request that label, and both
run in the `release` environment. No pull-request or fork workflow names it.

Dedicate the Mac, or at least a separate standard macOS account on it, to the
runner: no personal files, keys or signed-in accounts. Prepare that account:

- Xcode 27.0 selected with `xcode-select -s`, its licence accepted and first
  launch completed; `xcrun --show-sdk-version` must print `27.0`.
- Homebrew at `/opt/homebrew` with `colima docker docker-buildx e2fsprogs make`
  and the formulae the app job installs. Both jobs install the pinned LLVM
  formulae with `tools/github_macos.py toolchains`.
- Rust 1.98.1 through rustup, with the `aarch64-unknown-linux-musl` target,
  and Python 3.14 first on `PATH`.
- The reviewed lz4 1.10.0 and zstd 1.5.7_1 kegs in one directory. The app
  bundles them and checks their hashes.
- A Colima ARM64 `vz` VM with every CPU of the Mac, 24 GiB memory and a
  400 GiB disk, using Docker as its runtime. The Debian x86 compatibility
  root builds in an emulated amd64 container inside that VM; Rosetta is not
  used.

Install the official `actions/runner` osx-arm64 release after checking its
SHA-256 against the release notes, and install it as a launchd agent with
`./svc.sh install`. Keep the account logged in. The runner's `.env` file sets:

| Variable | Value |
| --- | --- |
| `LIMEN_RELEASE_RUNNER` | `1`; credential setup refuses other self-hosted runners |
| `LIMEN_HOST_TOOLS_DIR` | the reviewed keg directory |
| `LIMEN_RUNNER_CACHE` | the release cache, outside the work directory |
| `DOCKER_HOST` | Colima's socket |
| `PATH` | Python 3.14, Cargo, `/opt/homebrew/bin`, system paths |
| `ACTIONS_RUNNER_HOOK_JOB_STARTED` | a script run before every job |
| `ACTIONS_RUNNER_HOOK_JOB_COMPLETED` | a script run after every job |

Repository runners can't be limited to one workflow, so the start hook does
it. It fails the job before any step unless the repository, the event (a `v*`
tag push, or a manual run from the protected branch), the workflow file
(`release.yml`) and the triggering account all match the runner's
configuration. It then empties the workspace and `RUNNER_TEMP`, checks free
space, waits for any other VM workload on the Mac to finish, and starts
Docker's VM for the runtime job. The completion hook removes stopped
containers, empties Docker only when its data passes `DOCKER_KEEP_GIB` and the
release cache when it passes `RUNNER_CACHE_KEEP_GIB`, stops the VM, deletes
keychains left in the work directory and empties the workspace again.
Checkout never persists the token.

In Settings > Actions > General, require approval for fork pull-request
workflows from all external contributors. The workflow checks also fail if a
job outside the release workflows names the runner.

The runtime job allows 900 minutes and needs 250 GiB free when it starts; the
app job allows 360 minutes and needs 100 GiB. Builds use every CPU
(`LIMEN_BUILD_JOBS` per step in the workflows); the DXVK compatibility build
is held to 6 jobs (`LIMEN_DXVK_COMPAT_JOBS`), above which its compile fails.

Between jobs the Mac keeps Docker's images and build layers, and the release
cache. Only the runtime job writes the cache, after its Linux components
built, with `tools/release_runner_cache.py`: the `build/upstream` sources, the
Steam client packages, and the kernel, Proton (with its build tree, which the
media builders read) and FFmpeg outputs. Each is saved with a SHA-256 manifest
and every byte is checked against it on restore; builders then check their
own source pins and output identities. An output is restored only when its
recipe key matches: its builder scripts, the repository files they read and
the build settings. The other components have no output identity and build
in every job. Signed-runtime reuse still skips the whole runtime job when no
runtime input changed.

## Prepared source and notice input

Before the first build, prepare a reviewed tar.gz pinned by
`LIMEN_RELEASE_INPUTS_SHA256`, served over HTTPS from `LIMEN_RELEASE_INPUTS_URL`
or kept on the release Mac at the path in its runner `.env` as
`LIMEN_RELEASE_INPUTS_FILE` with the variable
`LIMEN_RELEASE_INPUTS_ON_RUNNER=true`; release planning then leaves the check
to the release Mac's jobs, which run it before any build. It contains:

```text
initramfs-limen
initrd-notices/inventory.json
initrd-notices/...
sources/<corresponding-source archive or numbered part>
source-delivery.json
```

Use the existing pinned initrd, or regenerate it with
`scripts/build-runtime-initrd` and verify that replacement. The notice inventory
must have schema 1, kind `alpine-initrd`, complete notices and exactly one
`initrd/initramfs-limen` artifact with the selected bytes' SHA-256 and size.
The Alpine notice collector must have its matching APK, packaging and source
inputs; a checksum alone is insufficient.

`source-delivery.json` has schema 1,
`corresponding_source_delivery_complete: true`, and a `files` object mapping
every other archive member's relative name to its `sha256` and byte `size`.
Only set the completion field after reviewing exact upstream revisions,
submodules, local patches, generated source inputs, required build scripts and
licences against the selected binaries. This record is the maintainer's review;
the workflow verifies its hashes, not legal conclusions.

The sources directory must contain actual corresponding-source archives,
including relevant upstream and distribution sources. The Limen source archive
generated from the release tag supplements them. Package sources by component
so each complete archive stays below GitHub's 2 GiB asset limit.

 Keep source filenames distinct from
`Limen.dmg`, `runtime-inputs.json` and other generated assets.

Alpine publishes no kernel APK with its release media. The collector binds
the modloop to its aports `linux-lts` revision through the release image's
own kernel configuration and modloop; give it that `kernel` record in the
source inputs, or it reports the packaging gap. Release planning rejects
incomplete input before expensive builds.

## Build stages and runtime reuse

The runtime job builds on the release Mac with the same builders as a local
build. Kernel, Mesa/Venus/Zink, FEX, coherent Proton/Wine/DXVK/VKD3D-Proton,
Neptune PE components, tools and prewarm tools build in ARM64 containers
first, without the signing key in the environment; a second pass assembles
and signs the guest. Release mode refuses the development manifest key.

The Debian x86 compatibility root is exported from an emulated amd64
container; assembly uses that archive and package inventory as data. PE
cross-compilation runs in ARM64 containers.

Assembly builds the pinned zstd 1.5.7 encoder with `scripts/build-zstd-host`
and prepends `build/runtime/zstd-host/bin` to PATH. Canonical seed archives
use GNU tar, level 9, a 128 MiB window and one worker. Do not substitute the
runner's system encoder: exact bytes matter when the app reconstructs an
update. The app bundles the reviewed ARM64 macOS encoder at the same version.

The optional symbols archive is a separate asset, never part of a player's
download. Keep its index alongside the matching signed manifest. Full runtime
assets and optional large deltas are split into verified 64 MiB parts below
GitHub's 2 GiB asset limit. An immutable HTTPS mirror may provide the same
part bytes and hashes; changing hosts must not change trust or verification.
The signed runtime receipt also binds the symbols archive; unchanged-runtime
reuse downloads and verifies that archive with its notices. An older receipt
without the symbols identity can't be reused.

To prepare an optional delta, set `LIMEN_RUNTIME_DELTA_BASE_PACKAGE` to the
exact reviewed previous full package when running `scripts/build-runtime-package`.
Pass the resulting delta and the previous package to the staging tool's
`--delta` and `--delta-base` options. The publisher requires that same base
to recreate and verify the delta, and the app requirement must include it
through `LIMEN_RUNTIME_DELTA_PACKAGE`. Keep the full download available:
missing references, insufficient reconstruction space or corrupt deltas use
the full package. The hosted workflow does not yet select a previous package
automatically; do not claim a tag has delta assets unless its staged receipt
actually contains them.

For a staged chunk/delta requirement, use `LIMEN_RUNTIME_REQUIREMENT` and
`LIMEN_RUNTIME_VERIFY_PACKAGE` together. The latter is the matching local
full package, checked against the requirement before recording provenance;
it does not override URLs or hashes in the reviewed record.

Before rebuilding, planning examines the newest published signed runtime
receipt. If its conservative Linux input digest, trust and prepared-input hash
match, it downloads the existing parts, verifies the production signature,
part/package hashes and GitHub attestation, and reuses those bytes. UI-only
changes do not rebuild Linux. Changes to shared core, packaging or conservative
input dependencies can request a rebuild. An app using reused data keeps the
original immutable runtime download URLs.

The macOS release job runs on the release Mac because the accepted CGL recipe
requires SDK 27.0. It checks the SDK, installs the
hash-pinned LLVM 23.1.7 and 15.0.7 Homebrew formulae, builds the host libraries
and app, signs, submits using `notarytool --key`, and staples both app and DMG.
No converter bytes are modified.

A timeout or a full disk fails the build; never substitute components
silently to get past it. The Proton build alone uses roughly 4 GB of sources,
17 GB of build products and a 6.8 GiB SDK image, more than a hosted runner's
disk.

## First release

1. Repository creation, the initial commit and publication are maintainer
   operations.
2. Configure the environment, tag ruleset, variables and secrets above. For a
   private staging repository, confirm Enterprise Cloud support for required
   reviewers and artifact attestations before enabling releases.
3. Resolve and stage the source/notice bundle, then enter its pinned URL and
   hash. Provision the exact private converter SDK and public-key variables.
4. Run the source checks on main and review the CPU and native results.
5. From the reviewed public checkout, create an annotated Alpha tag and push
   that tag explicitly:
   `git tag -a v0.2.0-alpha.1 -m 'Limen 0.2.0 alpha 1'`, then
   `git push origin refs/tags/v0.2.0-alpha.1`.
   These are maintainer commands; automation does not move tags.
6. Approve the protected jobs after checking the commit and workflow diff.
   Record the release Mac's free disk before and after each job and the
   elapsed times. Don't publish the first build; use it to check that the
   time limits and space are enough.
7. Download the draft assets. Verify `SHA256SUMS`, production runtime/feed
   signatures, Developer ID signature, stapled tickets and attestations:
   `gh attestation verify Limen.dmg --repo OWNER/REPO`.
   Reassemble runtime parts in their signed requirement order before verifying
   the complete package's attestation.
8. Complete local acceptance below and review sources, notices and SBOM.
   Edit the public release notes, then publish the existing draft manually.
   Keep Alpha/Beta marked prerelease; Stable remains a normal release.

Draft assets include DMG, runtime parts, signed runtime input/requirement
records, signed channel feed, SHA-256 checksums, SPDX dependency inventory,
host/guest/kernel/initrd notices and source archives. The SPDX inventory uses
NOASSERTION where a reviewed SPDX licence expression is unavailable; original
licence texts remain in the notice archives. The app's bundle check fails
when a bundled library is not the build its notice entry names. A draft
doesn't approve source delivery or gameplay.

## Local acceptance

The release workflow doesn't boot Limen's VM. Before publication, use an
isolated local test installation and disposable disk, and record:

- Fresh setup from the draft runtime URLs and an interrupted/resumed download.
- Runtime signature rejection and changed-package rejection; an unchanged
  runtime upgrade retains installed games and settings.
- Correct desktop, Steam and live route matrix frames, input, resize and normal
  shutdown. Capture actual loader paths with one explicit Vulkan ICD.
- A game played from its menu into gameplay, with audio, a save and relaunch,
  and a graphics setting change.
- Stable default, Beta/Alpha opt-in, settings persistence, manual update check,
  bad-signature rejection, a signed newer-version download revealed in
  Finder, and rejection of a DMG whose bytes differ from the signed feed.
- Gatekeeper acceptance and ticket validation on a clean Mac.

Never share personal disks or accounts with a runner; see
[Release Mac](#release-mac).

Update downloads remain user initiated. Settings > General > Updates selects
Stable (default), Beta or Alpha; early channels also accept later stable
versions according to SemVer. Check at startup defaults Off. Feeds are immutable
per-release `stable.json`, `beta.json` or `alpha.json` assets with detached
Ed25519 signatures. The checker discovers published releases and verifies the
selected feed. It records the highest verified version per selected channel
in `app-updates/history.json` under Application Support and refuses any later
signed offer below it, so a release list that hides newer releases cannot
steer the app back to an older one. Hiding all newer releases is not detected.
Never withdraw a published release without publishing a higher version: apps
that saw it refuse lower offers. When someone chooses Download, the app
fetches the DMG itself into the private (0700) `app-updates/` folder, checks
the signed size and SHA-256, and only then reveals it in Finder; a mismatch
deletes the file and shows an error. It never opens or installs the image.
Feeds expire after 180 days (`FEED_LIFETIME_DAYS` in `tools/github_release.py`):
publish at least one new tag per channel within that time (the quarterly
security refresh release does this), or apps behind the latest release cannot
update from the app.

## GitHub limits

These apply to the hosted planning, reuse and draft jobs.

| Resource | Current documented allowance |
| --- | --- |
| Public Linux ARM64 standard runner | 4 vCPU, 16 GB RAM, 14 GB advertised SSD |
| Private Linux ARM64 standard runner | 2 vCPU, 8 GB RAM, 14 GB advertised SSD |
| Standard Apple-silicon macOS runner | 3 M1 vCPU, 7 GB RAM, 14 GB advertised SSD |
| Hosted job execution | 6 hours maximum |
| Cache | 10 GB per repository by default; unused caches evict after 7 days |
| Workflow artifacts | Shared plan storage; Free 500 MB, Pro 1 GB, Team 2 GB, Enterprise 50 GB; upload action limit 500 artifacts/job |
| Release assets | Each file strictly below 2 GiB; up to 1,000 assets/release |
| Nested virtualization on macOS ARM64 | Unsupported |
| Linux ARM64 private availability | Available since 2026-01-29; private jobs consume included/billed minutes |
| Signing protections in private repos | Required reviewers and attestations require the appropriate Enterprise plan |

Standard hosted execution is free for public repositories. Budget artifact and
cache storage separately; public execution does not remove service quotas.
For private execution, current overage rates are $0.005/Linux ARM64 minute,
$0.006/Linux x64 minute and $0.062/macOS minute. A provisional cold-release
budget of 900 Linux ARM64 minutes, 15 x64 minutes and 180 macOS minutes is
$15.75 before included minutes and storage. An app-only release with 15 ARM64
minutes and 180 macOS minutes is about $11.24. Both are estimates.

Primary references: [runner specifications](https://docs.github.com/en/actions/reference/runners/github-hosted-runners),
[ARM64 private availability](https://github.blog/changelog/2026-01-29-arm64-standard-runners-are-now-available-in-private-repositories/),
[runner images](https://github.com/actions/runner-images),
[ARM Linux image](https://github.com/actions/partner-runner-images/blob/main/images/arm-ubuntu-24-image.md),
[Actions limits](https://docs.github.com/en/actions/reference/limits),
[cache restrictions](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching),
[release limits](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases),
[pricing](https://docs.github.com/en/billing/reference/actions-runner-pricing),
[environment protection](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments),
[attestations](https://docs.github.com/en/actions/how-tos/secure-your-work/use-artifact-attestations/use-artifact-attestations),
[converter product](https://developer.apple.com/metal/shader-converter/),
[self-hosted runners](https://docs.github.com/en/actions/hosting-your-own-runners/managing-self-hosted-runners/about-self-hosted-runners),
[runner job hooks](https://docs.github.com/en/actions/hosting-your-own-runners/managing-self-hosted-runners/running-scripts-before-or-after-a-job).
