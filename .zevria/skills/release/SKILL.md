---
name: release
description: >
  Prepare a Zevria release, including version bumps, categorized release notes
  (features, bug fixes, breaking changes, and related updates), validation,
  version tags, and review of workflow-created GitHub drafts. Use when asked to
  release Zevria, cut a new version, or write its release notes.
---

# Release Zevria

Follow the repository's release process rather than inventing another publishing
path. Deliver accurate, user-facing release notes and a verified release handoff.
Applying this skill does not authorize commits, pushes, workflow dispatches,
remote draft edits, or publication. Perform only the stages the user authorized;
if asked only for release notes, do not bump versions or start a release.

**CI-only execution:** do not build or validate on the local machine, even when
reference documentation includes local command examples. Do not run local Cargo
commands, tests, format/lint checks, CLI or installer smoke tests, or archive
inventory/checksum scripts, and do not reproduce CI failures locally. Local work
is inspection, editing, Git operations, and reading/recording GitHub status,
logs, and receipts. Push the reviewed source and watch GitHub Actions; all
executable release gates run there.

## 1. Establish the release scope

- Read `AGENTS.md`, `docs/releases.md`, `.github/workflows/release.yml`,
  `.github/workflows/test.yml`, the root `Cargo.toml`, and `crates/zevria/Cargo.toml`.
  Consult `docs/transcript-performance.md` for provider-prefix gates and
  `docs/windows.md` for platform acceptance requirements. Re-read these sources
  on each release; versions, targets, commands, and gates can change.
- Inspect the worktree, staged changes, branch, remotes, tags, and recent history.
  Preserve unrelated user work. Do not reset, clean, stash, or stage everything.
- Confirm the intended version, source commit/ref, previous release, and whether
  this is stable or a prerelease. If the version is unspecified, propose a bump
  with a reason and obtain confirmation before changing it. Backward compatibility
  is not required by this project, but breaking changes must still be documented.
- Determine the previous published release on the relevant ancestry/channel,
  using authenticated GitHub release information when available. For a stable
  release, account for changes since the previous stable release, not just the
  latest release candidate. Do not assume the highest local tag is published or
  that an API/authentication failure means no release exists. Report offline
  uncertainty and ask for the baseline if it cannot be established safely.
- Review the complete commit range and resulting diff, including configuration,
  CLI, protocol, transcript, installer, dependency, and platform changes. Include
  intended local changes only when they will be committed into this release.
  For the first release, review the intended source without inventing a base tag.

## 2. Prepare categorized release notes

Write in clear English unless another language was requested. Describe the user
impact, not merely commit subjects or implementation details. Consolidate related
commits, omit reverted or unreleased work, and substantiate claims from the diff,
PRs, tests, and documentation. Never invent features, issue numbers, performance
measurements, security fixes, compatibility, or platform acceptance.

**Every changelog item must be concise.** This applies to both GitHub release
notes and any committed changelog. Use one short sentence per bullet whenever
possible: state what changed and include only essential context or required
user action. Cut implementation details and repetition before finalizing.

Use these headings in this order, omitting empty sections rather than adding
"None" entries:

- **Breaking Changes**: incompatible CLI/config, Rust API, event protocol,
  transcript/storage, installation, or behavior changes. Explain the old and new
  behavior and the migration action. State explicitly when no migration exists,
  a manual reset is required, or older sessions/data cannot be used. Do not claim
  compatibility just because compilation passes.
- **Features**: new capabilities, with the relevant command or setting when useful.
- **Bug Fixes**: the affected behavior and how it is corrected.
- **Improvements**: user-visible refinements that are neither new features nor fixes.
- **Performance**: latency, throughput, memory, or caching changes; include numbers
  only with verified measurements and their context.
- **Security**: confirmed security changes and required user action; never disclose
  secrets or nonpublic vulnerability details without authorization.
- **Deprecations**: discouraged interfaces, replacements, and any known timeline.
- **Documentation**: significant guidance and onboarding changes.
- **Build and Dependencies**: packaging, installers, dependency/runtime requirements,
  CI, tests, and developer tooling that matter to consumers or maintainers.
- **Known Issues**: verified limitations, platform caveats, and available workarounds.

Put breaking changes first even when the originating commit was labeled `feat`,
`fix`, or `refactor`. Do not duplicate an item across categories unless a distinct
migration instruction is needed. Include issue/PR references only when verified.

Use this structure, replacing all placeholders and keeping only populated
categories. Use the actual local date when dating a release, never a guessed date.
The source must be the full immutable commit SHA, not a branch name:

```markdown
# Zevria v<VERSION>

<One or two sentences summarizing the release's most important user impact.>

## Breaking Changes
- <Changed contract or behavior; required migration or reset.>

## Features
- <New capability and how to use it.>

## Bug Fixes
- <Previously incorrect behavior and the correction.>

## Improvements
- <Meaningful refinement.>

## Performance
- <Verified improvement and measurement context, if measured.>

## Security
- <Confirmed security change and required action.>

## Deprecations
- <Deprecated interface and replacement.>

## Documentation
- <Significant documentation update.>

## Build and Dependencies
- <Packaging, dependency, CI, or tooling change.>

## Known Issues
- <Verified limitation and workaround, if available.>

Source commit: `<FULL_SOURCE_SHA>`
<!-- zevria-release-source: <FULL_SOURCE_SHA> -->
```

For a notes-only request before the source is finalized, label the result a draft
and state that the source SHA/marker is pending; do not invent a SHA or insert a
placeholder marker into a GitHub draft. Prepare a Markdown notes file in a
user-requested location or a temporary file, and report its path. Update an
existing changelog if the repository uses one; do not introduce a new permanent
changelog convention without being asked. The source marker belongs in the
GitHub notes, not a committed changelog: finalize it after the release commit
exists so the commit never needs to contain its own SHA.

## 3. Align the package version and delegate validation to GitHub CI

- The `zevria` package currently inherits `[workspace.package].version` from the
  root `Cargo.toml`. Inspect before editing. Make targeted version-only changes
  to the manifests and corresponding local package entries in `Cargo.lock`;
  do not upgrade dependencies or hand-edit their checksums. Let CI's locked
  Cargo commands report any inconsistency; do not run Cargo locally to check it.
- Read the final package identity from CI's locked metadata evidence. The tag
  must be exactly `v` plus the `zevria` package version, including any
  prerelease/build suffix. Never reuse a published version or change its tag,
  including a published prerelease.
- Prefix shell commands with `rtk`. Inspect the current workflow and docs for
  required CI gates, targets, desktop exclusions, toolchain, profiles, and
  locking policy. Required coverage includes formatting, locked workspace and
  all-target checks/tests, and the default-feature production release build.
  Do not provide or execute a local validation/build recipe.
- Preserve the provider's cacheable prompt prefix. Before pushing, compare the
  workflow's actual filters by test name with `docs/transcript-performance.md`;
  a step title or a matching count does not establish coverage. Run every
  explicit gate as well as the ordinary suite, checking raw libtest listings
  so every filtered gate selects at least one test.
- CI must run the separate provider/host `cache-diagnostics` regressions required
  by the workflow. Never enable `cache-diagnostics` or `--all-features` on the
  production build; diagnostic tests and production packaging remain separate.
- CI must perform the help, exact-version, offline skill-listing, extracted
  package, installer, inventory, checksum, and uploaded-asset checks. Hosted
  smoke tests use disposable homes/workspaces, not real credentials/config.
  Inspect CI receipts rather than running these checks locally.
- A build-only dispatch skips the draft job. Before tagging, exercise the actual
  upload-verification code in hosted CI with offline fixtures that accept a
  complete upload and reject missing or extra assets and same-size corruption.
  Fixtures do not replace verification of the real uploaded bytes on the tag run.
- Inspect hosted coverage before tagging. If a required check is missing, add or
  repair it in CI within the authorized source-change scope, or report a blocker.
  Never substitute local checks, skip a gate, or weaken an assertion to release.
  CI does not establish native Windows or interactive acceptance; collect
  maintainer evidence and report remaining manual checks without running them
  on the local machine.

## 4. Use the existing draft-release workflow

1. Review the version, notes, diff, and CI plan with the user. If committing is
   authorized, stage only intended release changes and commit them. Do not tag a
   dirty worktree or silently exclude intended files. Resolve the committed
   source SHA after every amendment and keep pending notes/checkpoints aligned.
2. With push/dispatch authorization, push the source branch to the confirmed
   `origin` and watch its CI. Dispatch `release.yml` at that source ref before
   tagging. Both branch CI and the build-only release checks must pass at the
   final source SHA, even if they use different runner images. Use the repair
   loop below for source failures. A dispatch is always build-only, even for a
   version tag; it cannot create or repair a GitHub Release. Verify the run's
   event, ref, and immutable source rather than assuming a selected branch
   stayed unchanged. Record its run ID and attempt.
   After an amendment, watch newly triggered CI and dispatch the new source;
   rerunning an old run cannot test the amended commit.
3. After explicit version-tag push authorization, create an annotated `v<VERSION>`
   tag at the reviewed commit and push only that tag to the confirmed remote.
   Check both local and remote tag/release state first. If the tag already
   exists, stop the normal push and follow the recovery rules in §5.
   The tag run independently rebuilds its own source.
4. Wait for the entire tag workflow, all native targets, bundle assembly, and
   draft upload verification to succeed. An independent green `test.yml` run is
   not a substitute. Let the workflow create its draft; do not bypass it with a
   hand-created release or manually substituted artifacts.
5. Inspect the draft's numeric release ID, tag, prerelease flag, source SHA, exact
   Rust version, assets, and checksums. Derive exact asset names/targets from the
   current workflow; its current bundle has three platform archives and
   `SHA256SUMS`. These packages are unsigned and unnotarized, not package-manager
   publications.
   - Read the exact Rust version from that run's recorded prepare outputs or
     summary. If reading rustup logs, select the installed/updated/unchanged
     toolchain result, not a parenthetical previous version. A broad search for
     every `rustc` version can include both old and selected compilers; stop if
     the selected version cannot be established unambiguously.
   - Read hosted bundle/upload verification receipts for the explicit successful
     run ID and attempt. CI must verify the expected inventory, archive members,
     and `SHA256SUMS` against archive bytes. The tag job must re-download every
     uploaded asset by ID, including `SHA256SUMS`, and match its SHA-256 to the
     corresponding file's digest in that run's verified bundle. Names, sizes,
     and API digest metadata alone do not replace a required hosted gate.
     Missing CI evidence is a blocker, not a reason to run local archive/checksum
     helpers. Stop on unexpected inventory; do not delete unrelated assets to
     make it pass.
   - Inspect the GitHub asset metadata and CI-confirmed hashes against the tag
     run, not the build-only run. Independent builds can produce different
     archive hashes at the same source; do not require dry-run/tag-run hash
     equality or substitute dry-run artifacts.
6. Once no run/retry is active, replace generated commit-list notes with the
   reviewed categorized notes only if remote draft editing is authorized. First
   read the existing body and preserve exactly one matching
   `<!-- zevria-release-source: FULL_40_CHARACTER_SOURCE_SHA -->` marker. Preserve
   useful attribution/compare links without leaving a second uncategorized change
   list. Keep the release a draft and preserve its tag, title, and prerelease flag.
   - Immediately before editing, re-read the release by numeric ID and check
     that its body, identity, assets, and latest workflow attempt still match the
     reviewed evidence. Reconcile unreviewed maintainer changes rather than
     overwriting them, and reverify evidence invalidated by a retry.
   - Inspect the installed `gh release edit --help` before using `--notes-file`.
     Make a notes-only edit; omit flags that set release identity or publication
     state. After editing, re-read by release ID and verify the reviewed body,
     exactly one matching source marker, draft/tag/title/prerelease identity,
     and unchanged verified asset IDs, upload states, sizes, and digests.
   - Capture the fresh `html_url` after the edit. A draft URL can change while its
     release ID and tag remain the same; do not use an old URL as identity or
     report it without refreshing.
7. Hand the reviewed draft to the maintainer for separate manual publication.
   Never publish automatically as a side effect of preparing notes or tagging.
   Require complete assets, a successful final workflow, appropriate platform
   evidence, and no active retry before recommending publication.

## 5. Recover safely and report evidence

### Monitor hosted workflows and handle CLI differences

- Inspect installed `gh` subcommand help before assuming flags can be combined.
  If `--slurp` is rejected with `--jq` or `--template`, obtain complete paginated
  JSON with `--paginate --slurp` and parse it locally. Preserve every page and
  propagate API errors; never turn a failed lookup into an empty release list.
- Monitor the recorded run ID with structured status/job data. Check the source,
  trigger/ref, latest attempt, `status`, and `conclusion`; only a completed run
  with a successful conclusion establishes workflow success. A nonzero
  `gh run watch` exit can instead be an EOF, timeout, or API transport failure.
  Retry transient read-only requests with bounded backoff, without redispatching
  the workflow, rerunning jobs, or changing tags merely to repair monitoring.
  A fresh dispatch can queue behind an older run on the same ref; monitor the
  new run ID rather than redispatching or reusing the older result.
- Logs may be unavailable through `gh run view --log` while a run is in progress.
  Poll structured status/jobs until logs are available, then inspect them;
  unavailable logs alone are not a failed job. Persistent API/authentication
  failures leave state unverified and block release mutations; they do not
  justify bypassing a gate.

### Repair source failures before tagging

Within an authorized release/CI-repair scope, use this loop for actual source or
workflow failures. Do not run local builds, tests, linters, smoke tests, or other
validation to reproduce or check a fix.

1. Inspect the failed job's logs, assertions, and exact runner image when
   available. Distinguish production, fixture, and runner service failures
   before editing. Fix only the affected layer. For example, a fixture that
   launches a binary under a new name should use a standalone executable rather
   than assume a renamed multicall utility behaves the same. Preserve runner
   coverage, existing assertions, and provider-prefix behavior.
2. Inspect the branch tip, worktree, staged diff, and remote refs. Amend only the
   agent-owned last commit for this ongoing release, before any release tag
   references it. Preserve unrelated user work and record the confirmed remote
   source-branch SHA. If the tip is unrelated or already tagged, stop rather than
   amending it. Authorization for a local amendment or fast-forward push does
   not authorize rewriting an already-pushed branch; confirm that scope first.
3. Stage only the intended fix files and amend that commit, normally with
   `rtk git commit --amend --no-edit`. If unrelated changes are already staged,
   stop and resolve scope instead of including or unstaging them. Update a stale
   commit message if needed; do not attach old validation claims to changed source.
4. If the confirmed remote tip is an ancestor of the amended commit, use a
   normal fast-forward push to `origin`. For an authorized non-fast-forward
   update, use an explicit lease, never an unconditional `--force`. Substitute
   the previously confirmed, nonempty source-branch name and remote SHA:

   ```sh
   rtk git push --force-with-lease="refs/heads/$branch:$expected_remote_sha" \
     origin "HEAD:refs/heads/$branch"
   ```

   Rewrite only that untagged source-branch tip, not all refs or any release tag.
   If the lease fails or branch protection rejects the push, stop and report the
   conflict; do not refresh the expected SHA blindly, discard someone else's
   commits, bypass protection, or escalate to an unconditional force push.
5. Record the new full source SHA and invalidate prior-source CI receipts and
   pending source markers. Watch the newly triggered branch CI and start a new
   build-only release run at the amended source. Check its actual source/run ID;
   do not rerun an older workflow expecting it to pick up the fix. Repeat the
   scoped repair, safe push, and hosted validation until required gates pass,
   then finalize the reviewed notes/source marker and tag that exact SHA.

### Recover from transient or tagged-workflow failures

For a confirmed transient infrastructure failure with no source change, follow
`docs/releases.md` and retry the original run within the authorized scope rather
than manufacturing an amendment. A rerun retains its original source. Never
amend a tagged commit. All builds and verification of any fix still run in
GitHub CI.

A failed create/upload can leave an incomplete draft: never recommend publishing
it. Preserve the source marker and maintainer edits so draft retries remain
valid. Stop on published, unmarked, or conflicting releases rather than claiming
or overwriting them.

#### Hosted macOS runner capacity retries

- Repeat automatically only with explicit authorization for capacity-only
  retries at the current stage. Require the original run's latest attempt to be
  `completed/failure`, with no retry active. A canceled macOS job qualifies only
  if no runner was assigned, no steps ran, and GitHub's check-run annotations
  confirm a hosted runner-acquisition failure. A cancellation or capacity notice
  alone is not enough. Every other job must have passed or been skipped as
  expected, including downstream jobs blocked by the cancellation.
- Before every retry, recheck the original run ID, latest attempt, trigger/ref,
  immutable source SHA, and retained artifacts needed for a failed-jobs rerun.
  For a tag run, recheck the remote tag object and peeled SHA and confirm by
  authenticated release lookup that no draft or release exists. An existing
  draft or expired prerequisites require separate recovery under
  `docs/releases.md`, not another capacity-only retry.
- Use **Re-run failed jobs** on that run. Allow one retry controller per run and
  one request per failed attempt. Wait 60 seconds before the first retry, then
  double the delay for consecutive capacity failures, up to five minutes. For
  each wait, tell the maintainer which attempt failed, why, and the next planned
  retry time with timezone; include the latest attempt link. After a request,
  verify and record the new attempt and link. If the response is ambiguous,
  re-read GitHub state rather than sending the request again.
- Stop when the run succeeds, the authorization ends, state cannot be verified,
  or GitHub rejects the retry. Also stop for build, test, upload, or other failures
  outside the authorized scope. Do not redispatch, change the source or tag, or
  skip a required gate to recover from runner capacity.

### 构建失败且从未发布的标签：唯一例外

已打标签后如需修改源码或工作流，默认递增版本。只有维护者针对本次替换单独明确授权，
才可按 `docs/releases.md` 的 “Replacing a failed, unpublished tag” 保留版本号。
发布请求、修复授权和先前的打标签许可都不等于替换授权。

1. 核对本地和远端标签、原始标签对象 ID、解析后的提交 SHA 及对应的标签推送记录。
   最新尝试必须在创建草稿前以 `completed/failure` 结束，且没有排队、运行或重试中的任务。
   使用能看到草稿的凭据分页查询全部发布记录并复核历史。曾发布过（含预发布）、存在草稿、
   无法确认历史或发现冲突时停止。不得删除草稿或发布记录来满足条件。
2. 保留原提交，在同一版本号下另行提交修复。新 SHA 必须重新通过分支 CI 和仅构建发布工作流。
   向维护者列出仓库、标签、原标签对象 ID、旧/新提交 SHA、失败及通过的运行记录，说明已有克隆
   可能仍保留旧标签，取得并记录仅针对这组信息的一次性批准。
3. 推送前重查上述状态。仅在隔离的检出目录准备新注释标签，用 `--no-follow-tags` 和
   `--force-with-lease=refs/tags/<tag>:<old-object-id>` 单次更新该标签。租约必须绑定原始远端
   标签对象 ID，而不是注释标签指向的提交。不得先删后建、无条件强推或绕过保护；状态变化
   或租约失败时停止并重新审查。
4. 核实新对象和解析后的提交，记录新旧两次尝试。必须等待新 SHA 的标签推送触发全新运行，
   按 §4 重新核验构建、上传字节和草稿来源，再交接人工发布。不得沿用旧产物或旧验证结论。

### Checkpoint and resume without duplicating actions

- Store release notes, checkpoints, and logs in a durable untracked per-release
  directory outside `target/` and other disposable build output. Use
  `<git-common-dir>/zevria-release-prep/v<VERSION>/` by default, resolving
  `<git-common-dir>` with `rtk proxy git rev-parse --path-format=absolute --git-common-dir`
  so the same checkout and its linked worktrees use the same receipts.
- Record the version/tag, baseline and full source SHA, confirmed remote,
  maintainer-authorized stages and retry scope, notes path, workflow run
  IDs/attempts and exact toolchains, retry receipts and next retry time if any,
  numeric release ID, draft snapshots before and after edits, verified asset
  inventory/hashes, completed stages, and next action. Do not store credentials
  or copy release-specific values and incident logs into this permanent skill.
- Keep progress and errors visible in the session output even if writing a local
  log fails. A stopped monitor or missing local receipt does not establish a
  GitHub failure. If either occurs, first recover current state and required
  evidence from GitHub; do not replay a write merely because the local receipt
  is missing.
- On continuation, inspect the current worktree, remote refs, release identity
  and body, latest run attempts, and artifacts against those receipts. Reuse
  completed-stage evidence only while its relevant source and verification
  context still match. Re-establish changed validation evidence through GitHub
  CI, not local commands. An intentional repair amendment changes the source
  and needs fresh CI receipts; mere continuation must not duplicate commits,
  pushes, dispatches, tag creation, or note edits.
- Checkpoints are evidence, not authorization or a replacement for required
  gates. Stay within the user's authorized stages, preserve maintainer edits,
  and retain the manual-publication boundary. Stop on conflicting source, tag,
  or release state; never infer replacement approval from a checkpoint.

Finish with the version/tag, baseline and source SHA, notes file or draft location,
files changed, GitHub CI results, workflow run IDs/attempts, release ID and fresh
URL, remaining blockers, and the exact next authorized/manual action. State that
no local builds/validation were run. Clearly distinguish prepared, tagged, built,
draft-ready, and published; never claim a release was published merely because a
tag was pushed or a draft exists.
