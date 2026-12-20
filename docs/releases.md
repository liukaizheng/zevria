# Release packages and maintainer procedure

[Release packages](../.github/workflows/release.yml) builds, tests, and packages
three native targets. A version-tag push can create a **draft** GitHub Release
only after its own complete build/test matrix and bundle assembly succeed.
Publication is always a separate, manual maintainer action. An independent green
`test.yml` run cannot substitute for these release checks.

[Cross-platform checks](../.github/workflows/test.yml) still run on branch pushes,
pull requests, and manual dispatches. Pushing a version tag starts the release
workflow without repeating the cross-platform workflow.

## Downloads and platform scope

For package version `<version>`, the release has exactly four workflow-managed
assets:

| Download | Native build/test baseline | Contents at archive root |
| --- | --- | --- |
| `zevria-v<version>-x86_64-pc-windows-msvc.zip` | Windows x64, MSVC, `windows-2022` | `zevria.exe` |
| `zevria-v<version>-x86_64-unknown-linux-gnu.tar.gz` | Linux x64, GNU, `ubuntu-22.04` | `zevria` |
| `zevria-v<version>-aarch64-apple-darwin.tar.gz` | Apple Silicon macOS, `macos-15` | `zevria` |
| `SHA256SUMS` | SHA-256 of the three archives, sorted by basename | Plain text |

These runner labels define the acceptance baseline, not a promise of compatibility
with every OS release. Linux is validated against Ubuntu 22.04's GNU environment;
Alpine/musl and older distributions are not claimed. There is no Intel macOS,
Linux ARM64, or Windows ARM64 package. These are **unsigned and unnotarized**
standalone executables. The repository's installer scripts are **not additional
release assets**. There is no package-manager publication.
OS security policy may block an unsigned executable; use your organization's
review process rather than assuming a checksum is a signature.

Builds use default production features. In particular, neither `cache-diagnostics`
nor `--all-features` is enabled for the distributed executable. See the
[diagnostic-feature warning](cache-diagnostics.md#enable-explicitly). Versioned
runners and one exact Rust version per run improve consistency but do not promise
bit-for-bit reproducibility. Runner images and downloaded dependencies/tools can
still change between runs.

## Standalone installers

The self-contained repository entry points are `install.sh` (Bash 3.2+) and
`install.ps1` (Windows PowerShell 5.1 / PowerShell 7 on Windows x64). They require
HTTPS access to GitHub; Bash also needs curl, tar, standard platform utilities,
and either sha256sum or shasum. PowerShell uses built-in .NET facilities. They
install **only Zevria**, without Rust, RTK, Git for Windows Bash, or provider setup.

Moving installer-source URLs (usable after the files land on `main`):

```text
https://raw.githubusercontent.com/liukaizheng/zevria/main/install.sh
https://raw.githubusercontent.com/liukaizheng/zevria/main/install.ps1
```

Quick installation of the latest published stable binary:

```sh
curl -fsSL --proto '=https' --proto-redir '=https' https://raw.githubusercontent.com/liukaizheng/zevria/main/install.sh | bash
```

```powershell
irm https://raw.githubusercontent.com/liukaizheng/zevria/main/install.ps1 | iex
```

These one-liners execute downloaded source. **Download and inspect** instead when
appropriate; do not disable execution policy or bypass organization security controls:

```sh
curl -fsSL --proto '=https' --proto-redir '=https' -o install.sh https://raw.githubusercontent.com/liukaizheng/zevria/main/install.sh
less install.sh
bash install.sh --help
bash install.sh v0.0.1
```

```powershell
Invoke-WebRequest -UseBasicParsing https://raw.githubusercontent.com/liukaizheng/zevria/main/install.ps1 -OutFile install.ps1
Get-Content -LiteralPath ./install.ps1
./install.ps1 -Help
./install.ps1 -Version v0.0.1
```

Replace example version `0.0.1` with a published version. Both scripts accept
SemVer with/without `v`, including published prereleases and build metadata.
Omitting the version or specifying `latest` selects stable only. Latest resolves
one canonical GitHub release tag; archive and `SHA256SUMS` then use that same
explicit tag. An unavailable version/asset fails rather than substituting another.
Checksums and archive inventory are validated before extraction; staged
`--version` must match before anything replaces the installed executable.

**Pinning installer source is different from pinning the binary.** Replace `main`
in the raw URL with a reviewed full source commit SHA or tag *containing the
installer files*, and still pass a binary version if reproducibility is needed:

```sh
ref=REVIEWED_COMMIT_SHA_OR_TAG
curl -fsSL --proto '=https' --proto-redir '=https' -o install.sh "https://raw.githubusercontent.com/liukaizheng/zevria/$ref/install.sh"
# Inspect it before execution.
bash install.sh 0.0.1
```

```powershell
$ref = 'REVIEWED_COMMIT_SHA_OR_TAG'
Invoke-WebRequest -UseBasicParsing "https://raw.githubusercontent.com/liukaizheng/zevria/$ref/install.ps1" -OutFile install.ps1
# Inspect it before execution.
./install.ps1 -Version 0.0.1
```

### Roots, PATH, reruns, and recovery

The default root is `<resolved-home>/.zevria`, and the executable is under `bin`.
Unix requires an absolute `HOME`. Windows uses valid absolute `HOME`, then
`USERPROFILE`, then combined `HOMEDRIVE`/`HOMEPATH`. An absolute `ZEVRIA_INSTALL`
overrides only the executable root; it does **not** relocate config, credentials,
histories, or skills. Controls and PATH delimiters (`:` on Unix, `;` on Windows)
are rejected. Installation destinations must not be links/reparse points.

```sh
ZEVRIA_INSTALL="$HOME/Applications/Zevria" bash install.sh 0.0.1 --no-path-update
```

```powershell
$env:ZEVRIA_INSTALL = 'C:\Users\you\Applications\Zevria'
./install.ps1 -Version 0.0.1 -NoPathUpdate
```

Automatic PATH setup prefers this bin over competing user/Cargo entries, removing
duplicates of this bin while retaining unrelated entries and their order:

- Bash: an owned block in `.bashrc` and the first existing `.bash_profile`,
  `.bash_login`, or `.profile`; create `.bash_profile` when none exists.
- zsh: an owned `.zshrc` block under `ZDOTDIR`, or home when unset.
- fish: an owned `fish/config.fish` block under `XDG_CONFIG_HOME`, or `~/.config`.
- Missing supported profiles are created. Existing symlinks remain symlinks;
  broken/unwritable/ambiguous targets are left untouched with manual instructions.
- Unknown shells or failed profile updates do not undo an installed binary.
  Arbitrary later startup code can still reorder PATH.
- Windows: prepend to unexpanded **user** PATH while preserving its registry type,
  and to the installer process PATH; no machine PATH or elevation. Existing
  `%ENVIRONMENT_REFERENCES%` survive. A root containing a literal `%` cannot safely
  be added to an existing expandable PATH; choose another root or invoke directly.
  Machine-level entries or shell aliases can still shadow it—use the printed
  absolute executable path and repair competing entries yourself.

A piped Bash process cannot change its parent shell; source the printed profile
path or open a new shell. PowerShell executed in the current process can refresh
that process; `powershell -File` / `pwsh -File` cannot refresh their parent. Restart
terminals from a refreshed environment (sign out/in if necessary). Opt-out skips
all profiles and persistent/process PATH changes, not binary installation.

Reruns deliberately replace the **selected root**, including downgrades and
same-version repairs; installations in other roots remain unchanged. Verification
failures leave the old executable untouched. Replacement stages on the destination
filesystem rather than overwriting a live file. The Unix installer keeps a backup
of the previous executable and rolls back handled replacement failures. If recovery
fails, it reports where the backup was retained for manual restoration. A Windows lock requires closing Zevria and
rerunning—no user process is killed. To return to an older release, rerun the
installer with that version and the same root.

Power loss or forced termination can leave installer-owned `.zevria-install.*`
(Windows `.zevria-install-*`) recovery directories. Inspect and preserve any
`previous` / `previous.exe` backups; restore the intended executable or rerun for
that root. Never recursively delete the shared `.zevria` root as a repair step.
The installers never change provider material.

### Verify and install a manual download

Download the archive for your native environment and `SHA256SUMS` from the same
published release. GitHub's automatically generated source archives are not the
executable packages. Verify before extracting or running the binary.

For Linux or macOS, in the download directory (replace this example version):

```sh
version=0.0.1
# Linux x64; use aarch64-apple-darwin on Apple Silicon macOS.
archive="zevria-v${version}-x86_64-unknown-linux-gnu.tar.gz"
awk -v name="$archive" '$2 == name' SHA256SUMS > selected.sha256
# On macOS, replace sha256sum --check with shasum -a 256 --check.
# Chaining prevents extraction/execution after a failed checksum check.
test "$(wc -l < selected.sha256 | tr -d ' ')" = 1 &&
  sha256sum --check selected.sha256 &&
  tar -xzf "$archive" &&
  ./zevria --version
```

For Windows, in PowerShell:

```powershell
$version = '0.0.1'
$archive = "zevria-v$version-x86_64-pc-windows-msvc.zip"
$lines = @(Get-Content SHA256SUMS | Where-Object { $_.EndsWith("  $archive") })
if ($lines.Count -ne 1) { throw 'Missing or duplicate checksum entry' }
$expected = ($lines[0] -split '  ', 2)[0]
$actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $archive).Hash
if ($actual -ine $expected) { throw 'Checksum mismatch' }
Expand-Archive -LiteralPath $archive -DestinationPath zevria-package -ErrorAction Stop
.\zevria-package\zevria.exe --version
```

If you downloaded all three archives, `sha256sum --check SHA256SUMS` (Linux) or
`shasum -a 256 --check SHA256SUMS` (macOS) verifies the entire bundle. Checksums
detect corruption or mismatched downloads; they are not independent proof of
publisher identity. After verification, place the executable in a directory on
your user `PATH`. Unix tar archives preserve executable permission.

### Dependencies are not bundled

- Keep **RTK** on `PATH` in Zevria's command environment; Zevria's built-in
  [command conventions](instructions/command-conventions.md) require it for
  model-driven commands. The unrelated crates.io package named `rtk` is not the
  required tool.
- `zevria.exe` runs natively and uses **Git for Windows Bash** for command tools,
  even when launched from PowerShell. `ZEVRIA_GIT_BASH` can select a valid Git
  Bash executable. See [Windows setup](windows.md) for Git Bash, RTK, and the
  interactive acceptance checklist.
- Interactive use needs a suitable terminal. Model-driven use needs configured
  provider/model roles. See [Getting started](../README.md#getting-started).
  Help, version, and offline management need no live provider or command backend.

### Offline installer validation

`tests/install/test_unix.py` uses disposable homes/profiles and fixture tarballs;
`test_windows.ps1` uses real fixture executables/ZIPs but intercepts persistent
PATH reads/writes. Production installers have no alternate mirror/checksum-bypass
flags. `test.yml` runs system Bash fixtures on Linux/macOS (including Bash 3.2),
ShellCheck and fish profile checks, plus Windows PowerShell 5.1 and PowerShell 7.
Unix fixtures verify default and custom roots, executable replacement, and
recovery. Native Windows CI covers noninteractive startup and process cleanup.
See the [Windows checklist](windows.md#troubleshooting-and-acceptance) for checks
that require a real terminal or clipboard.

## Maintainer prerequisites and release preparation

1. Ensure GitHub Actions is enabled and repository policy allows the release job's
   `GITHUB_TOKEN` to write repository contents. No personal access token or model
   provider credentials are needed. All other jobs have read-only contents
   permission, and actions are pinned to full commit SHAs with version comments.
2. Review and **commit the entire intended source and `Cargo.lock`**. Include the
   workflow and all required platform/launcher changes; an untracked local file
   or dirty worktree is not part of a tag build. This workflow does not stage,
   commit, bump versions, or repair the lockfile for you.
3. Align the `zevria` Cargo package version (currently inherited from
   `[workspace.package]`) and the desired tag. The tag must be exactly `v` plus
   the metadata version: for example, `0.0.1` requires `v0.0.1` and
   `0.2.0-rc.1` requires `v0.2.0-rc.1`. Cargo-valid SemVer prereleases are supported
   and marked prerelease, but still remain drafts. A pushed `v*` tag with a
   different or malformed version fails before the native matrix.
4. Prefer a successful manual build-only run of that exact source first. Ensure
   the [Windows real-machine checklist](windows.md#troubleshooting-and-acceptance)
   has appropriate evidence; automated native tests do not establish interactive
   Windows terminal or clipboard behavior.
5. After review and authorization, create and push a version tag pointing at the
   intended committed source. Both lightweight and annotated tags are supported.
   For example, run these yourself after confirming version and `HEAD`:

   ```sh
   git tag -a v0.0.1 -m 'Zevria v0.0.1'
   git push origin v0.0.1
   ```

   Pushing the tag authorizes the draft workflow, not publication or a later
   tag replacement. See [Replacing a failed, unpublished tag](#replacing-a-failed-unpublished-tag)
   for the only exception to tag immutability.

## What the workflow gates

The dependency chain is `prepare → native build/test matrix → assemble → draft`.

- **Prepare:** checks out the triggering commit, reads locked Cargo metadata,
  validates the identity, resolves stable Rust once, and records the immutable
  source SHA, version, and exact Rust toolchain version. Every native job checks
  out that SHA and uses that exact toolchain and explicit target.
- **Native matrix:** sets up Node.js 24, Python 3.12, the RTK revision shared with
  `test.yml`, and native C/C++ tools (including MSVC and verified Git Bash on
  Windows). It runs locked workspace/all-target checks, builds the real debug
  executable required by ACP process fixtures, and runs locked workspace tests.
  Caches are separated by OS, target, Rust version, and lockfile.
- **Additional Linux gates:** formatting, all six explicit default-feature
  [provider-prefix release gates](transcript-performance.md#permanent-provider-prefix-release-gates),
  with nonempty test-filter checks, and a separate provider/host
  `cache-diagnostics` regression test invocation. These checks never enable the
  diagnostic feature on the subsequent production build.
- **Package validation:** builds only the production `zevria` executable with
  `--locked --release` and default features. Both the original and extracted
  executable must pass `--help`, the exact expected `--version`, and
  `skills list --json`. Each smoke invocation set uses disposable
  HOME/USERPROFILE and workspace directories with inherited Zevria overrides
  removed. Each native job additionally feeds its **freshly built archive** and
  sidecar (served as `SHA256SUMS`) through the actual installer with offline fixture
  transport, then runs all three smoke commands on the installed executable.
  Windows exercises both PowerShell editions. No published-release substitute,
  real registry/profile changes, interactive session, or live model is used.
- **Assembly:** downloads only this run's target artifacts, retains their separate
  directories to detect duplicate/unexpected files, requires all three exact
  archives and sidecar checksums, verifies every digest, and assembles a sorted
  `SHA256SUMS`. The final `zevria-v<version>-bundle` Actions artifact contains only
  the three archives plus that manifest. Target artifacts and the bundle have
  14-day retention (subject to repository policy).
- **Draft:** only a matching version-tag **push** can enter the write job. It
  rechecks the four-file bundle and remote tag's resolved commit before writing.
  Creation uses the existing tag with `--verify-tag`, an explicit title,
  generated release notes, and the source marker described below. The job then
  requires exactly four uploaded assets, downloads them by asset ID, and checks
  each SHA-256 against that run’s bundle. It records the verified asset IDs,
  sizes, and digests in the run summary. It never creates a tag or publishes the
  draft.

The matrix does not fail fast: a failed platform does not cancel the other
platforms, but **any failure blocks release creation**. Per-ref concurrency uses
`cancel-in-progress: false`; a newer run must not interrupt an in-progress draft
upload. This is not a guarantee that every pending run will be queued forever.

### Windows linker selection and preflight

Git for Windows includes an unrelated `usr\bin\link.exe`. Release commands run
in Git Bash, whose `PATH` can find that utility instead of Visual Studio's MSVC
linker. Release run `36301066140`, job `108568689470`, failed this way while
linking dependency build scripts during RTK installation, before Windows workspace
builds or tests had started.

The Windows setup initializes the native x64 Visual Studio developer shell,
derives `bin\Hostx64\x64` from `VCToolsInstallDir`, and requires both `cl.exe` and
`link.exe` there. It exports the resolved, unquoted absolute linker path as
`CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER` through `GITHUB_ENV` for subsequent
steps, while retaining the compiler/library environment and Git Bash verification.
It does not rely on PATH ordering, a fixed Visual Studio edition/toolset version,
global `RUSTFLAGS`, or nightly Rust options.

Before the pinned RTK installation, a Windows-only Bash preflight:

- Validates the inherited linker setting against the expected MSVC file and tests
  rejection of missing, empty, relative, quoted, nonexistent, directory, and Git
  utility paths. It reports the configured linker and PATH-resolved `link.exe`
  separately; finding Git's utility on PATH is not itself a failure.
- Builds a temporary dependency-free executable with a real `build.rs` twice:
  once in Cargo's implicit-host mode (as used by RTK installation), and once with
  `--target x86_64-pc-windows-msvc` (as used by workspace release commands). Both
  builds are offline with separate clean output directories. Each executable must
  print a known marker supplied by the build script.
- Puts Git's `usr\bin` first on PATH **only in the probe subprocess environment**
  to exercise the original collision. Subprocesses have timeouts and preserve
  compiler diagnostics on failure; temporary files are cleaned up without touching
  repository manifests or `Cargo.lock`.

This preflight does not replace RTK installation/behavior probes or any workspace,
provider-prefix, production-build, extracted-binary, or checksum release gates.

## Manual build-only dry run

Once `release.yml` is present on the repository's default branch, open **Actions →
Release packages → Run workflow**, select the intended ref, and run it. Alternatively,
with an authenticated GitHub CLI, explicitly dispatch a branch or tag:

```sh
gh workflow run release.yml --ref YOUR_BRANCH_OR_TAG
```

Dispatch is **always build-only**, including `--ref v0.0.1`. It runs the same native
checks, builds, extraction and installer smoke tests, and bundle assembly, but cannot create or
update any GitHub Release. Download `zevria-v<version>-bundle` from that run's
Actions artifacts and inspect its four files/checksums. A dry run does not promote
its artifacts into a later tag run; the tag run independently builds its source.

Do not treat a workflow merely being added or statically linted as hosted
acceptance. Require all three native jobs and assembly to succeed, including the
Windows linker preflight, RTK installation, workspace tests, production build,
extracted-binary and fresh-package installer smoke tests, and checksum verification. Confirm the draft job was
skipped and dispatch created no release. Record the tested source commit and run
ID; local linting or mocked probes do not establish Windows acceptance. Real draft
creation needs a separately authorized version-tag push.

## Retry and recovery

- A failure before the draft job creates no release. Inspect the failing job;
  do not drop the platform, bypass tests, or weaken provider-prefix gates to make
  it pass. Native dependency or existing platform-test failures are release
  blockers, not permission for an unrelated application rewrite.
- For a transient failure, use GitHub's **Re-run failed jobs** or **Re-run all
  jobs** on the original run. The same run can reuse already successful target
  artifacts; rerun targets replace only their target-specific artifact. Assembly
  revalidates the complete inventory. If artifacts have expired, rerun all jobs.
  Reruns retain the original commit SHA and ref: rerunning a failed tag workflow
  does **not** pick up a later workflow commit. To test corrected source/workflow
  code, use a new build-only dispatch selecting the corrected ref after separate
  push/dispatch authorization, and verify its recorded source SHA.
- A partial create/upload failure may leave an **incomplete, unpublished draft**.
  Rerun the failed draft job after fixing the operational problem and while the
  bundle is retained. A full rerun may resolve a newer stable Rust version;
  record the new run summary. Exact Rust consistency is per run, not across runs.
- If a release already exists, a retry requires it to be a draft, have the
  expected prerelease flag, and contain exactly one matching source marker in
  its notes:

  ```text
  <!-- zevria-release-source: FULL_40_CHARACTER_SOURCE_SHA -->
  ```

  Preserve this marker when editing notes. Retries do **not** regenerate or
  overwrite maintainer-edited notes/title, and do not remove unrelated assets.
  They replace only the three expected archive filenames and `SHA256SUMS`, and
  stop before replacing anything if there are unexpected assets.
- Published releases, missing/conflicting source markers, mismatched prerelease
  flags, moved/deleted tags, duplicate tag releases, and API/authentication failures
  stop the job. Only a successful paginated release listing with no matching
  release permits creation; a failed lookup is never treated as absence.
  An unmarked or conflicting draft requires maintainer investigation, not a
  replacement tag.
- Uploads are not atomic. `gh release upload --clobber` deletes an existing asset
  before uploading its replacement. A failed retry can therefore leave missing
  files. **Never publish while a run/retry is in progress or after a failed
  upload.** Wait for the final complete-asset verification and a successful job.
- If source or workflow code must change, commit the fix and use a new aligned
  version and tag by default. Only the exception below permits keeping the same
  version. A manual dispatch cannot create or repair a GitHub Release.

### Replacing a failed, unpublished tag

**Published versions and their tags are immutable**, including prereleases.
Removing a release or changing its title does not free its version for reuse.
A failed build, on the other hand, need not consume a version number. A
maintainer may authorize a single replacement of that tag as follows:

1. **Establish eligibility.** Record the repository, exact tag, remote tag object
   ID and resolved commit. Verify that the latest `release.yml` tag-push attempt
   for that source completed with `failure` before creating a draft. No run or
   retry for the tag may be active. Check the complete, authenticated GitHub
   release listing with draft visibility and the release history. Stop if the
   version was ever published, a draft exists (even with no assets), or the
   evidence is incomplete or conflicting. Never delete a draft to qualify.
2. **Verify the fix.** Keep the original commit intact. Make a new commit with
   the same package version, review its diff and notes, and require both branch
   CI and a fresh build-only dispatch to succeed at that exact SHA.
3. **Obtain separate approval.** Show the maintainer the failed run and attempt,
   repository, tag, old object ID, old and new commit SHAs, and passing CI runs.
   Explain that existing clones may retain the old tag. Record explicit approval
   for this exact replacement. A general release request or approval to fix CI
   is not enough.
4. **Replace only the approved ref.** Prepare an annotated tag at the new SHA
   in an isolated checkout. Immediately recheck the remote ref, release history,
   drafts and runs. If unchanged, update only `refs/tags/<tag>` in one push with
   `--no-follow-tags` and `--force-with-lease=refs/tags/<tag>:<old-object-id>`.
   Use the reviewed remote ref value, **not** the peeled commit of an annotated
   tag. Never delete then recreate the remote ref, use unconditional force, or
   bypass protection. If the lease fails or state changes, stop and re-review.
5. **Verify the new push.** Record the new tag object ID and resolved commit.
   Require a new tag-push run for the corrected SHA, not a rerun of the old
   source. Repeat the full matrix, bundle and uploaded-byte verification and
   check the draft's source marker before the usual manual publication review.
   Keep both attempts in the release record; never reuse old assets or receipts
   as evidence for the new source.

## Review and manually publish

After the entire tag workflow succeeds:

1. Open the draft linked in the run summary. Confirm its source SHA and intended
   tag against the committed release source, and inspect the exact Rust version,
   target matrix, and checksums in the summaries.
2. Verify all four assets, download/check their hashes, and review the generated
   release notes. Add compatibility caveats and any manual platform acceptance
   evidence. Keep the source marker intact for any remaining retry.
3. Check that the draft/prerelease status is appropriate and that no release run
   or retry is active. Resolve incomplete uploads before proceeding.
4. Publish manually in GitHub only after that review. The workflow never performs
   this final step and refuses to alter the release once published.

For workflow changes, run `actionlint .github/workflows/release.yml` (with ShellCheck
available), inspect permissions/action pins and dependencies, and test identity,
archive inventory/checksum, and draft retry branches using local fixtures or a
mocked CLI. Never create a real tag or release solely to test failure handling
without explicit authorization.
