# Release Versioning: Tags Match the Cargo Version

## Goal and scope

At every release tag, the workspace version in `Cargo.toml` must equal the tag. Right after a release, `main` moves to the next development version. If a user pins `IABTechLab/edgezero/.github/actions/deploy-fastly@v1.1.0`, adds a git dependency with `tag = "v1.1.0"`, or runs `edgezero --version` on a build of that tag, they see `1.1.0`. A build of `main` between releases reports `1.2.0-dev`. That sorts after `1.1.0` and before `1.2.0`.

The same steps must work for projects built on EdgeZero. Trusted Server has the same problem today: its workspace version is `0.1.0` at its `v1.0.0` tag. So the release steps ship as composite actions next to the deploy actions. A downstream project pins them by tag, the same way it pins `deploy-fastly`.

In scope:

- Four composite actions under `.github/actions/`. Any Cargo workspace with one shared version can call them:
  - `set-workspace-version` sets the version everywhere Cargo records it.
  - `open-release-pr` opens the release PR.
  - `finish-release` runs after the release PR merges. It tags the merge commit, can create the GitHub release, and opens the next development-version PR.
  - `verify-release-tag` fails a tag-triggered job whose tag disagrees with the manifest.
- EdgeZero's own workflows that call those actions.
- `edgezero --version`.
- A tag ruleset so that only the release workflow can create `v*` tags.
- A guide for downstream projects, with Trusted Server as the worked example.

Out of scope:

- Publishing to crates.io. The owner does not want it. `publish = false` stays, and the comment at `Cargo.toml:20-28` keeps listing what blocks publishing.
- Generating changelog text from commit messages. The changelog is hand-written prose and stays that way.
- The version of `crates/edgezero-test-harness`. It is a separate workspace that nothing consumes.
- Moving or recreating existing tags.
- Pinning the `edgezero new` git fallback to a tag.
- Trusted Server's adoption PR. This spec shows how adoption would work, and Trusted Server's owners make that change.
- Updating a downstream project's EdgeZero pin when EdgeZero releases.

The last two items are listed under follow-ups.

## Decisions for the owner

Each item gives a recommendation. Implementation can start once these are settled. The implementation plan assumes every recommendation is accepted.

1. **Approach.** Recommendation: the composite actions in this spec, which move `main` to a development version after each release. The alternative is the hashbrown setup: release-plz with `git_only = true`, where `main` keeps the last released version until the next release PR. That setup has no development-version bump, and the survey below explains why it fits EdgeZero less well. Downstream reuse widens the gap. Trusted Server's publisher rejects annotated tags, and the one release-plz tag I looked at (hashbrown's `v0.17.2`) is annotated. I did not check whether release-plz can create lightweight tags. If the owner chooses release-plz, most of this document is replaced by a release-plz config and its workflow.
2. **First aligned version.** Set `main` to `1.1.0-dev` in the first implementation PR. `v1.0.0` stays as published, with `0.1.0` in its manifest. Users pin that tag, and moving it would change what their pins resolve to. Each downstream project picks its own first version. Trusted Server's changelog already has `## [1.2.0] - 2025-10-14` and older sections, while its newest tag is `v1.0.0`. A first release at `1.1.0` or `1.2.0` would collide with an existing heading, and `set-workspace-version` refuses that.
3. **Development version scheme.** After releasing `X.Y.Z`, `main` becomes `X.(Y+1).0-dev`, the way Bevy does. The next release's size is unknown at that point, and a minor release is the common case. The release PR sets an explicit version, so a patch (`X.Y.(Z+1)`) or major (`(X+1).0.0`) release is still one input away. nushell's alternative is a plain patch bump with no suffix (`0.117.1`). It reads like a real release, and that is the confusion the `-dev` suffix exists to prevent.
4. **Integration tags.** Tags such as `v0.0.12-rc-axum.202611.1` and `ts-axum-rc-20261111` were cut from integration branches, and their manifests do not match them. Recommendation: integration snapshots use a prefix other than `v`, as `ts-axum-rc-20261111` already does. This design has no release-candidate path. `finish-release` runs only on the base branch, so a candidate cut from another branch would need its own action. Add one when a release first needs a candidate.
5. **GitHub App.** Recommendation: create a GitHub App for EdgeZero releases. This needs an org admin. Without one, EdgeZero can still release with `GITHUB_TOKEN`, but a maintainer has to approve the CI runs on every release PR and bump PR (see Token below). A downstream project whose release starts when a tag is pushed, as Trusted Server's does, needs an App. A tag pushed with `GITHUB_TOKEN` starts no workflows. Every action takes the token as an input, so this choice changes no action code.
6. **Tag ruleset.** Restrict creation of `refs/tags/v*` to the release App. Without the ruleset, someone can still create a mismatched tag from the Releases page, and the guard can only report it after the fact.
7. **Changelog format and cut.** Recommendation: switch EdgeZero's changelog to Keep a Changelog headings, `## [Unreleased]` and `## [X.Y.Z] - YYYY-MM-DD`. Trusted Server already uses them, so one changelog step serves both projects.
   - Today `CHANGELOG.md` is byte-identical at `v1.0.0` and at `main` (`aecf3dbf`), and its only heading is `## Unreleased`.
   - The repository tree at `main` differs from `v1.0.0` only by version lines in five lockfiles, from the serde bump in #583. So that section describes `1.0.0`.
   - In the first implementation PR, rename it to `## [1.0.0] - 2026-12-07` and add an empty `## [Unreleased]` above it.
   - `scripts/check_outbound_docs_contract.mjs` finds its changelog table by the `### Platform resource metadata` heading, so the rename does not affect it.
   - The link text "Unreleased migration table" at `docs/guide/adapters/overview.md:91` should then name `1.0.0`.

## Where things stand

| Fact | Evidence |
| --- | --- |
| The workspace version has been `0.1.0` at every tag from `v0.0.1` to `v1.0.0` | `[workspace.package] version` at `Cargo.toml:29`, read at each tag |
| Ten crates inherit it | `version = { workspace = true }` in each `crates/*/Cargo.toml` except the test harness |
| Tags are lightweight. A maintainer created each one from the GitHub Releases page, targeting `main` | `git cat-file -t v1.0.0` returns `commit`; `gh release view v1.0.0` |
| Every release tag is an ancestor of `main` | `git merge-base --is-ancestor` for `v0.0.10` to `v1.0.0` |
| Six lockfiles record the versions of root-workspace members | root, `examples/app-demo`, `examples/geo-kv-prototype`, `examples/geo-spin-loader`, `crates/edgezero-test-harness/fixtures/reusable-app`, `crates/edgezero-test-harness/fixtures/request-fidelity` |
| CI already rejects a lockfile that disagrees with the manifest | `--locked` gates in `.github/workflows/format.yml` and `.github/workflows/test.yml` cover all six |
| `edgezero --version` fails | `#[command(name = "edgezero", about = "EdgeZero CLI")]` at `crates/edgezero-cli/src/args.rs:14` has no `version`; the binary prints `unexpected argument '--version'` |
| `edgezero new` outside a checkout tracks `main` | The git fallbacks at `crates/edgezero-cli/src/generator.rs:302` and `:339` carry no `tag` or `rev` |
| Users pin the deploy actions by ref | `uses: IABTechLab/edgezero/.github/actions/deploy-fastly@<ref>` in `docs/guide/deploy-github-actions.md` |
| `main` requires a PR, linear history and passing checks, with no bypass actors | the `main` ruleset (`deletion`, `non_fast_forward`, `pull_request`, `required_linear_history`, `required_status_checks`) |
| No ruleset covers tags | `gh api repos/IABTechLab/edgezero/rulesets` lists only branch rulesets |

Trusted Server, read at `c4eb9e7` on 2026-12-10:

| Fact | Evidence |
| --- | --- |
| Its workspace version is `0.1.0` at its `v1.0.0` tag, and all eleven members inherit it | `[workspace.package] version` in its root `Cargo.toml` |
| It pins EdgeZero by tag | `edgezero-* = { git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0" }` in its root `Cargo.toml` |
| Its release starts when a `v*` tag is pushed. That run builds, signs and publishes the binaries | `.github/workflows/release.yml` (`on: push: tags: ['v*']`) |
| Its publisher requires a lightweight tag at the source commit, and it refuses to run if a release or draft for the tag exists | `scripts/release/publish.mjs`: "Phase 1 requires a lightweight tag at SOURCE_COMMIT" and "Release or draft already exists" |
| Its changelog uses Keep a Changelog headings | `## [Unreleased]`, `## [1.2.0] - 2025-10-14` |
| Its second lockfile sits inside a root-workspace member, so Cargo never reads it | `crates/trusted-server-openrtb-codegen/Cargo.lock`. `cargo metadata` in that directory reports the repository root as `workspace_root` |

## How other Rust projects do it

None of the projects below derives the Cargo version from the tag. Each one commits the version to `Cargo.toml` and then creates the tag from that commit, or checks the tag against it. Where they differ is who writes that commit and what `main` says between releases. I read each project's repository on 2026-12-10.

| Project | How the version gets bumped | `main` between releases |
| --- | --- | --- |
| [hashbrown](https://github.com/rust-lang/hashbrown/blob/main/.github/workflows/release-plz.yml) | release-plz runs on every push to `main` and keeps a `chore: release vX.Y.Z` PR open. After that PR merges, release-plz creates an annotated `vX.Y.Z` tag and the GitHub release, then publishes to crates.io. | the last release (`0.17.2`) |
| [uv](https://github.com/astral-sh/uv/blob/main/scripts/release.sh), [ruff](https://github.com/astral-sh/ruff/blob/main/scripts/release.sh) | A maintainer runs `scripts/release.sh`, which uses rooster to open a "Bump version" PR. After it merges, a maintainer dispatches `release.yml`, which reads the version from the manifest and runs `gh release create`. | the last release |
| [ripgrep](https://github.com/BurntSushi/ripgrep/blob/master/.github/workflows/release.yml) | The maintainer commits the version and pushes the tag. The release workflow fails if `Cargo.toml` disagrees with the tag. | the last release |
| [wasmtime](https://github.com/bytecodealliance/wasmtime/blob/main/.github/workflows/release-process.yml) | A monthly cron cuts a `release-N` branch and opens "Bump Wasmtime to N+1" against `main`. | `53.0.0-dev`, one major ahead of the release in progress |
| [Bevy](https://github.com/bevyengine/bevy/blob/main/.github/workflows/post-release.yml) | A maintainer dispatches `post-release.yml`. It runs `cargo release <next>-dev --no-publish --no-tag --no-push` and opens "Bump Version after Release". | `0.20.0-dev`. The bump is manual and has fallen behind: `0.20.0` shipped on 2026-10-08 and `main` still says `0.20.0-dev`. |
| [nushell](https://github.com/nushell/nushell/pull/19512) | A "bump to dev version" PR follows each release. | `0.117.1`, a patch bump with no suffix |

wasmtime's version tool explains the `-dev` convention: "Development on `main` always happens on a `-dev` version so that it's clear the version is unreleased and unreleasable."

The tools:

- **release-plz** is what hashbrown uses. Version 0.3.151 added `git_only = true`, which reads the previous version from git tags rather than crates.io and also tags `publish = false` crates. Four things count against it here.
  - It has no development-version bump. From its code, a `-dev` version on `main` would most likely produce a `1.1.0-dev.1` release PR rather than `1.1.0`.
  - A ten-crate workspace needs its single-tag recipe to get one `v` tag. The code doesn't settle how that recipe combines with `git_only`.
  - It writes the changelog from commit messages. hashbrown's `0.17.2` notes listed "Merge pull request #754" and a bare "-" until a maintainer edited them, and EdgeZero's changelog is hand-written prose.
  - It works on one Cargo workspace. I expect the five nested lockfiles to need a separate step. I have not tested that.
- **cargo-release** can set the shared workspace version and stamp the changelog with `pre-release-replacements`. Since 0.23 it also runs on `publish = false` crates.
  - It once supported `-dev` versions. Version 0.18 made that opt-in, saying a `-dev` `main` makes it harder for crates.io dependents to `[patch]` in a version from git, and 0.22 removed it. EdgeZero has no crates.io dependents, so that reason does not apply.
  - Its default flow commits, tags and pushes from a maintainer's machine. The `main` ruleset rejects that push, and a squash merge would leave the tag on a commit that is not on `main`.
  - Bevy uses it only to set the version. For EdgeZero that job is one line in `Cargo.toml` plus a lockfile refresh.
- **release-please** cannot be used. Its `cargo-workspace` plugin rejects `version.workspace = true` ([googleapis/release-please#2111](https://github.com/googleapis/release-please/issues/2111), still open).
- **dist** builds artifacts when a tag is pushed and never changes versions. It ignores `publish = false` packages unless they set `dist = true`. EdgeZero ships no binaries, so dist has nothing to do here.

The design below follows wasmtime and Bevy for what `main` says between releases. It follows hashbrown and uv in creating the tag only after the release commit is on `main`, from the version in that commit. The bump to the next development version happens in the same run, so it can't fall behind the way Bevy's did. The design is bash scripts in four composite actions, with no release tool to install or configure.

If the owner drops the development-version requirement, release-plz with `git_only = true` becomes the better choice for EdgeZero alone. That holds only if a trial run shows the single-tag recipe works with `git_only`, and if each release PR's changelog gets edited by hand.

## Why the version cannot come from the tag at build time

Cargo reads the package version from the manifest. It has no hook that computes the version from git. [rust-lang/cargo#6583](https://github.com/rust-lang/cargo/issues/6583), which asks for one, has been open since 2019 and needs an RFC. Cargo also does not apply a version that CI rewrites before a build to the tagged tree. That tree is what EdgeZero's users get. A git dependency at `tag = "v1.1.0"` resolves the package from the commit's own `Cargo.toml`. A workflow that uses `deploy-fastly@v1.1.0` runs the action files from that commit. If CI set the version only while building release artifacts, every one of those users would still see the old version. So the tagged commit has to contain the version. The release process writes the version first and then checks the tag against it. It never derives the version from the tag.

## Design

### Version lifecycle

```
main  1.1.0-dev ─ feature PRs ─ "Release v1.1.0" PR ─┬─ "Start 1.2.0-dev" PR ─ 1.2.0-dev ─ ...
                                                     │
                                               tag v1.1.0
                                          (on the merge commit)
```

Each release costs two PRs. The `main` ruleset requires a PR for every change, and a squash merge gives the release commit a new SHA. So the tag can only be created after the release PR merges, from the commit that landed on `main`.

### The actions

The actions live next to the deploy actions, so a downstream project pins them the same way, for example `IABTechLab/edgezero/.github/actions/finish-release@v1.1.0`. Each action keeps its scripts in its own `scripts/` directory. Code they share lives in `.github/actions/version-core/scripts/`, the way the deploy actions share `deploy-core`. Their environment variables use the `EDGEZERO__VERSION__` prefix, because `EDGEZERO__RELEASE__` already belongs to the application-release actions.

| Action | Inputs | What it does |
| --- | --- | --- |
| `set-workspace-version` | `version`, `changelog` (default `CHANGELOG.md`, empty to skip) | Writes the version, refreshes lockfiles and, for a release version, starts the changelog section |
| `open-release-pr` | `version`, `github-token`, `base-branch` (default `main`), `changelog` | Checks the version against existing tags, runs `set-workspace-version`, pushes `release/v<version>` and opens the PR. Output: `pr-url` |
| `finish-release` | `github-token`, `create-release` (default `true`), `base-branch`, `changelog` | Tags the merged release commit, can create the GitHub release, and opens the next development-version PR. Outputs: `version`, `tag`, `tag-created`, `next-version-pr-url` |
| `verify-release-tag` | `tag` (default `${{ github.ref_name }}`) | Fails unless the tag is `vX.Y.Z` and the checked-out workspace version equals it |

A maintainer can also run `.github/actions/set-workspace-version/scripts/set-workspace-version.sh <version>` from a checkout.

### What a calling repository needs

The actions work in any repository that meets these conditions:

- Every member of the root workspace inherits `version = { workspace = true }` from one `[workspace.package] version`. The actions fail and name every member that reports a different version.
- Release tags are lightweight `vX.Y.Z` tags.
- The changelog uses Keep a Changelog headings, or the caller passes `changelog: ''`.
- The job provides `cargo`, `git`, `curl` and `jq`. The actions install nothing. The calling job sets up Rust the same way its other jobs do. The actions call the GitHub REST API with `curl`, as `require-github-environment` does.
- The token is passed to the action as an input, never interpolated into a `run:` script.
- The checkout uses `persist-credentials: false`. The actions push with the token they receive, passed per command as an HTTP header, and they never write it into `.git/config`.
- The token can write contents and pull requests. It must be an App token when the caller's own workflows have to start on the new tag or on the new PRs.

The actions never read local tags. A default `actions/checkout` is shallow and fetches no tags, so a check against local tags would pass without checking anything. The actions list tags with `git ls-remote --tags origin`. To read the manifest at a tag or branch, they fetch that one ref with `--depth 1` and read the file from it. The GitHub REST API is used only for pull requests and releases.

### `set-workspace-version`

This is the only code that writes the version.

1. It rejects anything that is not `MAJOR.MINOR.PATCH`, optionally followed by `-dev`.
2. It rewrites the `version` line under `[workspace.package]` in the root `Cargo.toml`. It finds that line by tracking section headers line by line. A pattern that spans brackets fails on Trusted Server's manifest, where `authors = []` sits before `version` in the same section. It writes the result to a temporary file and moves it into place, because `sed -i` takes different arguments on GNU and BSD. It fails if the section or the line is missing.
3. It reads the member names from `cargo metadata --no-deps` and fails unless every member now reports the new version.
4. It refreshes lockfiles. It considers every tracked `Cargo.lock` with a path entry for a member, meaning an entry with that member's name and no `source` line. If the lockfile's directory is a workspace root, as `cargo metadata --no-deps` run there reports, it runs `cargo metadata --format-version 1` there. It does not pass `--offline`. Otherwise it prints a warning and skips the file, because Cargo never reads it.
5. For a release version, it adds `## [X.Y.Z] - <date>` below `## [Unreleased]`. The changelog entries above it move into the new section, and `## [Unreleased]` is left empty. The date comes from `EDGEZERO__VERSION__RELEASE_DATE` when that is set, and from today's UTC date otherwise, so tests can fix it. It fails if `## [Unreleased]` is missing. If `## [X.Y.Z]` already exists, it does nothing when the workspace version already equals `X.Y.Z`, because that means a re-run. In every other case it fails. A `-dev` version leaves the changelog unchanged.

Trials of steps 2 to 4, run by hand:

- **EdgeZero.** On `main` at `aecf3dbf` with `1.1.0-dev`, the member-name rule picked the same six lockfiles listed above, each one its own workspace root. The diff was the one `Cargo.toml` line plus 40 `version =` lines across those lockfiles, with no other changes.
- **Without `--offline`.** With an empty `CARGO_HOME`, as on a fresh CI runner, `cargo metadata --offline` failed in `examples/geo-spin-loader` (`no matching package named 'anyhow' found`). Without `--offline` it downloaded the packages and changed only the three member version lines.
- **Trusted Server.** On a clone at `c4eb9e7`, the bump changed one `Cargo.toml` line and 11 lines in the root lockfile. The codegen lockfile is not a workspace root, so the step skipped it. Dependabot still updates that file, which does no harm.

In EdgeZero the action must not touch the following files. They hold the versions of generated applications and test fixtures, not EdgeZero's own:

- `crates/edgezero-cli/src/templates/root/Cargo.toml.hbs:14`
- `crates/edgezero-cli/src/templates/root/edgezero.toml.hbs:6`
- `crates/edgezero-adapter-spin/src/templates/spin.toml.hbs:5`
- the `version = "0.1.0"` fixtures in `crates/edgezero-cli/src/config.rs` and `crates/edgezero-core/src/manifest.rs`
- the fixture manifests under `crates/edgezero-test-harness/fixtures/`

A repo-wide search and replace of `0.1.0` would break all of them.

### `open-release-pr`

It runs from a manually dispatched workflow. It fails unless:

- `version` is `X.Y.Z`.
- it is greater than the newest remote tag matching `^v[0-9]+\.[0-9]+\.[0-9]+$`.
- the tag `v<version>` does not exist.

If an open PR from `release/v<version>` already exists, it returns that PR's URL and changes nothing. Otherwise it does four things:

1. It branches from `base-branch`.
2. It runs `set-workspace-version`.
3. It commits as `Release v<version>`. The commit author defaults to `github-actions[bot]`, and the caller can override it with the `git-user-name` and `git-user-email` inputs.
4. It pushes the branch and opens a PR titled `Release v<version>`.

Maintainers edit the changelog section in that PR as needed and squash-merge it.

The action owns its branches, `release/v<version>` here and `release/start-<N>` in `finish-release`, and force-pushes them. If an earlier run pushed the branch but failed to open the PR, a re-run replaces the branch and opens the PR. A branch with an open PR is never pushed again, so maintainers' edits in the PR are safe.

### `finish-release`

It runs on pushes to the base branch that change `Cargo.toml`. The caller puts it in a `release` concurrency group that does not cancel runs in progress. Every step does nothing if its result already exists. Re-running after a failure at any step therefore finishes the remaining steps.

1. **Read the version.** It reads `V` from the checked-out tree. If `V` ends in `-dev`, there is nothing to release, so it stops.
2. **Check the commit.** The checked-out `HEAD` must equal `GITHUB_SHA`, so the tag lands on the commit the version was read from.
3. **Tag.** If `v<V>` already exists, the `Cargo.toml` at that tag must say `V`, or the run fails. A matching tag means an earlier run got this far, so the step is done. If the tag is absent, `V` must be greater than the newest `vX.Y.Z` tag, or the run fails. That check stops `main` at `0.1.0` today from producing a `v0.1.0` tag. Then it creates a lightweight tag `v<V>` at `GITHUB_SHA` and pushes it with the token.
4. **GitHub release.** When `create-release` is `true` and no release exists for `v<V>`, it creates one with the changelog section for `V` as its notes. Trusted Server passes `false`, because its own publisher creates the release with the signed binaries and refuses to run if one exists.
5. **Next development version.** The next version `N` is `MAJOR.(MINOR+1).0-dev`. It fetches the base branch and reads its current `Cargo.toml`. If that no longer says `V`, or a PR from `release/start-<N>` is already open, it does nothing. Otherwise it branches from the base branch, runs `set-workspace-version <N>`, commits, pushes and opens a PR titled `Start <N> development`.

### `verify-release-tag`

A tag-triggered job runs it as its first step. It fails when the tag is not `vX.Y.Z` or when the checked-out workspace version differs. It cannot undo a bad tag, but it stops a release built from one. With the tag ruleset from decision 6, it is a backstop.

### EdgeZero's workflows

EdgeZero calls its actions by local path (`./.github/actions/...`), so a change to an action runs in EdgeZero's own release before any downstream project pins it.

- `.github/workflows/release-prepare.yml` runs on `workflow_dispatch` with a `version` input and calls `open-release-pr`.
- `.github/workflows/release.yml` runs on pushes to `main` that change `Cargo.toml`, and calls `finish-release` with `create-release: true`.
- `.github/workflows/release-tag-guard.yml` runs on pushed `v*` tags and calls `verify-release-tag`.

The two jobs that need Rust install it from `.tool-versions` the way `test.yml` does.

### Trusted Server as a downstream user

This section is based on reading Trusted Server's repository, plus the version-bump trial above. Nothing else here has been tested against it.

- Its new `release-prepare.yml` calls `IABTechLab/edgezero/.github/actions/open-release-pr@<edgezero tag>`.
- Its new `release-finish.yml` calls `finish-release` with `create-release: false` and an App token. The App token is what lets the tag push start Trusted Server's existing tag-triggered `release.yml`. That workflow then builds, signs and publishes as it does today. Its publisher's lightweight-tag requirement is met, because `finish-release` creates lightweight tags.
- Its `release.yml` adds `verify-release-tag` to the jobs that run on tags, before `build`.
- It also publishes prerelease tags such as `v0.1.1-rc.202610.1`, and its publisher accepts them. This design has no prerelease path (decision 4), so `verify-release-tag` would fail those tags. Trusted Server's tag job therefore runs it only for tags without a `-`, for example with `if: ${{ !contains(github.ref_name, '-') }}`. Its prerelease tags keep working as they do today.
- Its owners choose a first version that clears the headings already in its changelog (decision 2).

### Versioning the actions

The actions ship inside EdgeZero's tags. A downstream project pins a tag or a commit SHA, as it does for the deploy actions. Changes to their inputs or behavior go in EdgeZero's changelog under the same semver rules as the crates. No EdgeZero tag contains the actions until the first release they produce, which is `v1.1.0` if they merge before it. A downstream project that wants them earlier pins the merge commit's SHA.

### Token

GitHub's [workflow trigger docs](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow) say that events caused by `GITHUB_TOKEN` "will not create a new workflow run", with two exceptions. `workflow_dispatch` and `repository_dispatch` always run. `pull_request` `opened`, `synchronize` and `reopened` runs are created in an approval-required state.

So on a release PR or bump PR opened with `GITHUB_TOKEN`, the required checks wait for a maintainer to approve them before they can report and the PR can merge. hashbrown's release PR #730 was opened by `github-actions[bot]`, and a maintainer force-pushed to it twice before it merged with passing checks. A tag pushed with `GITHUB_TOKEN` starts nothing at all.

An installation token from `actions/create-github-app-token` avoids both problems. Checks start on their own, and the tag push starts tag-triggered workflows.

### Lockfile drift

Lockfile drift needs no new check. The existing `--locked` gates already fail a PR whose lockfiles disagree with the workspace version.

### `edgezero --version`

Add `version` to the `#[command(...)]` attribute at `crates/edgezero-cli/src/args.rs:14`. Clap then prints `CARGO_PKG_VERSION`. Generated app CLIs declare their own top-level `Args` in `crates/edgezero-cli/src/templates/cli/src/main.rs.hbs`, so this does not make them print EdgeZero's version. A unit test asserts that the output equals `env!("CARGO_PKG_VERSION")`. It is the quickest check that a build reflects its tag.

### Rollout

1. This spec.
2. `set-workspace-version` and `version-core`. In the same PR, EdgeZero uses the new script to set `main` to `1.1.0-dev`, switches the changelog headings, cuts the `1.0.0` section and adds `edgezero --version`.
3. `open-release-pr`, `finish-release` and `verify-release-tag`, EdgeZero's three workflows, and the downstream guide.
4. The first release through the process, `v1.1.0`. It is the first tag that contains the actions.

`main` must say `1.1.0-dev` before the workflows land. The lower-bound check in `finish-release` still covers a mistake in that order.

## Gotchas

- **Unbumped window.** Between the release PR merging and the `Start <N> development` PR merging, `main` says `V` while it moves past the tag. Merge the bump PR before anything else. If a later run of `finish-release` sees that `v<V>` already exists and points at an earlier commit, that is expected, and the run does nothing.
- **Prerelease versions and version requirements.** A requirement like `"1.1"` does not match `1.2.0-dev` ([Cargo book, pre-releases](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html)). Every internal dependency is a path dependency with no version requirement, so nothing inside the repo changes. Cargo also checks a `version` key written next to `git` against the dependency's manifest. A user who writes `{ git = "...", branch = "main", version = "1.1" }` would therefore get an error on a `1.2.0-dev` `main`. That consequence is inferred from the Cargo book and not tested. Users who pin a tag are unaffected, as Trusted Server does today. The deploy and generator docs should show tag pins without a `version` key.
- **Irregular tags.** `ts-axum-rc-20261111` and the `v0.0.12-rc-*` tags exist in EdgeZero, and Trusted Server has `v0.1.1-rc-axum.*` tags. Every "newest release" lookup filters to `^v[0-9]+\.[0-9]+\.[0-9]+$`.
- **`v1.0.0` keeps saying `0.1.0`.** `verify-release-tag` runs only on new tags, so it never reads `v1.0.0`.

## Follow-ups

- **Pin the generator.** With the version trustworthy, `edgezero new` can write `tag = "v<CARGO_PKG_VERSION>"` into the git fallback for a release build and `branch = "main"` for a `-dev` build. A generated project would then build against the EdgeZero that scaffolded it.
- **Downstream pin updates.** When EdgeZero releases, something should open a PR that moves Trusted Server's `tag = "v1.0.0"` pins to the new tag.
- **Release candidates.** See decision 4.
- **Publish to crates.io.** The blockers in the `Cargo.toml:20-28` comment are unchanged.

## Verification

- Action tests run with no network, against a path-only fixture workspace and a bare git remote, with `curl` faked. They are registered in `.github/actions/deploy-core/tests/run.sh`.
- `set-workspace-version 1.1.0-dev` on EdgeZero: `git diff --stat` lists `Cargo.toml` and the six lockfiles, and every `--locked` CI gate passes. The fork trial repeats it on a fresh runner with an empty Cargo cache.
- Workflows, on a fork with a throwaway version:
  - after the merge, a lightweight tag points at the squash commit on `main`.
  - the release notes match the changelog section.
  - the bump PR opens, and its required checks run.
  - re-running each workflow after it succeeds changes nothing.
- `edgezero --version` prints the manifest version (unit test, plus one manual run on the built binary).
