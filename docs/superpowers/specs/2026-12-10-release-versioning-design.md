# Release Versioning: Tags Match the Cargo Version

## Goal and scope

At every release tag, the workspace version in `Cargo.toml` must equal the tag. Right after a release, `main` moves to the next development version. If a user pins `IABTechLab/edgezero/.github/actions/deploy-fastly@v1.1.0`, adds a git dependency with `tag = "v1.1.0"`, or runs `edgezero --version` on a build of that tag, they see `1.1.0`. A build of `main` between releases reports `1.2.0-dev`. That sorts after `1.1.0` and before `1.2.0`.

In scope:

- A script that sets the version everywhere Cargo records it.
- A manual workflow that opens the release PR.
- A workflow that runs when the release PR merges. It tags the merge commit, creates the GitHub release and opens the development-version PR.
- `edgezero --version`.
- A tag ruleset so that only the release workflow can create `v*` tags.

Out of scope:

- Publishing to crates.io. The owner does not want it. `publish = false` stays, and the comment at `Cargo.toml:20-28` keeps listing what blocks publishing.
- Generating changelog text from commit messages. The changelog is hand-written prose and stays that way.
- The version of `crates/edgezero-test-harness`. It is a separate workspace that nothing consumes.
- Moving or recreating existing tags.
- Pinning the `edgezero new` git fallback to a tag. That is listed under follow-ups.

## Decisions for the owner

Each item gives a recommendation. Implementation can start once these are settled.

1. **Approach.** Recommendation: a repo script plus two workflows, which move `main` to a development version after each release. This document specifies that approach. The alternative is the hashbrown setup: release-plz with `git_only = true`, where `main` keeps the last released version until the next release PR. That setup has no development-version bump, and the survey below explains why it fits EdgeZero less well. If the owner chooses it, most of this document is replaced by a release-plz config and its workflow.
2. **First aligned version.** Set `main` to `1.1.0-dev` in the first PR. `v1.0.0` stays as published, with `0.1.0` in its manifest. Users pin that tag, and moving it would change what their pins resolve to.
3. **Development version scheme.** After releasing `X.Y.Z`, `main` becomes `X.(Y+1).0-dev`, the way Bevy does. The next release's size is unknown at that point, and a minor release is the common case. The release PR sets an explicit version, so a patch (`X.Y.(Z+1)`) or major (`(X+1).0.0`) release is still one input away. nushell's alternative is a plain patch bump with no suffix (`0.117.1`). It reads like a real release, and that is the confusion the `-dev` suffix exists to prevent.
4. **Integration tags.** Tags such as `v0.0.12-rc-axum.202611.1` and `ts-axum-rc-20261111` were cut from integration branches, and their manifests do not match them. Recommendation: integration snapshots use a prefix other than `v`, as `ts-axum-rc-20261111` already does. This design has no release-candidate path. The tagging workflow runs only on `main`, so a candidate cut from another branch would need its own workflow. Add one when a release first needs a candidate.
5. **GitHub App.** Recommendation: create a GitHub App for releases. This needs an org admin. GitHub runs CI on a PR opened with `GITHUB_TOKEN`, but each run waits until a maintainer approves it. With an App token, the checks start on their own. The App also gives the tag ruleset in decision 6 one actor to exempt: only the release workflow authenticates as the App. Without an App, the workflows use `GITHUB_TOKEN`, someone approves the check runs on every release PR and bump PR, and decision 6 needs some other way to let the workflow past the ruleset.
6. **Tag ruleset.** Restrict creation of `refs/tags/v*` to the release App. Without the ruleset, someone can still create a mismatched tag from the Releases page, and the guard can only report it after the fact.
7. **Changelog cut.** `CHANGELOG.md` is byte-identical at `v1.0.0` and at `main` (`aecf3dbf`), and its only heading is `## Unreleased`. The repository tree at `main` differs from `v1.0.0` only by version lines in five lockfiles, from the serde bump in #583. So that section describes `1.0.0`. Recommendation: in the first PR, rename it to `## 1.0.0 (2026-12-07)` and start an empty `## Unreleased`.

## Where things stand

| Fact | Evidence |
| --- | --- |
| The workspace version has been `0.1.0` at every tag from `v0.0.1` to `v1.0.0` | `[workspace.package] version` at `Cargo.toml:29`, read at each tag |
| Ten crates inherit it | `version = { workspace = true }` in each `crates/*/Cargo.toml` except the test harness |
| Tags are lightweight. A maintainer created each one from the GitHub Releases page, targeting `main` | `git cat-file -t v1.0.0` returns `commit`; `gh release view v1.0.0` |
| Every release tag is an ancestor of `main` | `git merge-base --is-ancestor` for `v0.0.10` to `v1.0.0` |
| Six lockfiles record the `edgezero-*` versions | root, `examples/app-demo`, `examples/geo-kv-prototype`, `examples/geo-spin-loader`, `crates/edgezero-test-harness/fixtures/reusable-app`, `crates/edgezero-test-harness/fixtures/request-fidelity` |
| CI already rejects a lockfile that disagrees with the manifest | `--locked` gates in `.github/workflows/format.yml` and the harness command in `CLAUDE.md` |
| `edgezero --version` fails | `#[command(name = "edgezero", about = "EdgeZero CLI")]` at `crates/edgezero-cli/src/args.rs:14` has no `version`; the binary prints `unexpected argument '--version'` |
| `edgezero new` outside a checkout tracks `main` | The git fallbacks at `crates/edgezero-cli/src/generator.rs:302` and `:339` carry no `tag` or `rev` |
| Users pin the deploy actions by ref | `uses: IABTechLab/edgezero/.github/actions/deploy-fastly@<ref>` in `docs/guide/deploy-github-actions.md` |
| `main` requires a PR, linear history and passing checks, with no bypass actors | the `main` ruleset (`deletion`, `non_fast_forward`, `pull_request`, `required_linear_history`, `required_status_checks`) |
| No ruleset covers tags | `gh api repos/IABTechLab/edgezero/rulesets` lists only branch rulesets |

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

The design below follows wasmtime and Bevy for what `main` says between releases. It follows hashbrown and uv in creating the tag only after the release commit is on `main`, from the version in that commit. The bump to the next development version happens in the same workflow run, so it can't fall behind the way Bevy's did. The design is one shell script and two workflows, with no release tool to install or configure.

If the owner drops the development-version requirement, release-plz with `git_only = true` becomes the better choice. That holds only if a trial run shows the single-tag recipe works with `git_only`, and if each release PR's changelog gets edited by hand.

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

### `scripts/release/set-version.sh <version>`

This script is the only code that writes the version. Both workflows call it, and a maintainer can run it locally.

1. It rejects anything that is not `MAJOR.MINOR.PATCH`, optionally followed by `-dev`.
2. It rewrites the `version` line under `[workspace.package]` in the root `Cargo.toml`.
3. It runs `cargo metadata --format-version 1` in every workspace whose tracked `Cargo.lock` names an `edgezero-*` package. It finds those workspaces with `git ls-files '*Cargo.lock'`, not from a fixed list, because nested workspaces keep being added. Running `cargo metadata` without `--locked` makes Cargo rewrite the recorded versions of path packages and leave every registry package alone.
4. For a release version, it moves the body of `## Unreleased` under `## X.Y.Z (YYYY-MM-DD)` and leaves an empty `## Unreleased` above it. For a `-dev` version it leaves the changelog unchanged.

I ran steps 2 and 3 by hand on `main` at `aecf3dbf` with `1.1.0-dev`. The diff was the one `Cargo.toml` line plus 40 `version =` lines across the six lockfiles, with no other changes. Step 3 must not pass `--offline`. With an empty `CARGO_HOME`, as on a fresh CI runner, `cargo metadata --offline` failed in `examples/geo-spin-loader` (`no matching package named 'anyhow' found`). Without `--offline` it downloaded the packages and changed only the three `edgezero-*` version lines.

The script must not touch these, because they are versions of generated applications and test fixtures, not EdgeZero's own:

- `crates/edgezero-cli/src/templates/root/Cargo.toml.hbs:14`
- `crates/edgezero-cli/src/templates/root/edgezero.toml.hbs:6`
- `crates/edgezero-adapter-spin/src/templates/spin.toml.hbs:5`
- the `version = "0.1.0"` fixtures in `crates/edgezero-cli/src/config.rs` and `crates/edgezero-core/src/manifest.rs`
- the fixture manifests under `crates/edgezero-test-harness/fixtures/`

A repo-wide search and replace of `0.1.0` would break all of them.

### Release PR: `.github/workflows/release-prepare.yml`

The workflow runs on `workflow_dispatch` and takes one input, `version`. It checks that:

- the input is `X.Y.Z`.
- it is greater than the newest tag matching `^v[0-9]+\.[0-9]+\.[0-9]+$`.
- the tag `v<version>` does not exist.

Then it runs `set-version.sh <version>`, commits to `release/v<version>` and opens a PR titled `Release v<version>`. Maintainers edit the changelog section in that PR as needed and squash-merge it.

### Tag, release and next version: `.github/workflows/release.yml`

The workflow runs on pushes to `main` that change `Cargo.toml`, in a `release` concurrency group that does not cancel runs in progress. Every step does nothing if its result already exists. Re-running the workflow after a failure at any step therefore finishes the remaining steps.

1. **Read the version.** It reads `V` from `cargo metadata --no-deps`, and every workspace member must report the same `V`. If `V` ends in `-dev`, there is nothing to release, so the workflow stops.
2. **Tag.** If `v<V>` already exists, the `Cargo.toml` at that tag must say `V`, or the run fails. If `V` is not greater than the newest `vX.Y.Z` tag, the run fails. That check stops `main` at `0.1.0` today from producing a `v0.1.0` tag. Otherwise the workflow creates an annotated tag `v<V>` at `GITHUB_SHA` and pushes it.
3. **GitHub release.** If no release exists for `v<V>`, the workflow creates one and uses the changelog section for `V` as its notes.
4. **Next development version.** The next version `N` is `MAJOR.(MINOR+1).0-dev`. If `main` no longer says `V`, or a PR from `release/start-<N>` is already open, the step does nothing. Otherwise it runs `set-version.sh <N>` and opens a PR titled `Start <N> development`.

Rollout order: the first PR sets `main` to `1.1.0-dev`, cuts the changelog and adds `set-version.sh` and `edgezero --version`. The workflows land in a second PR. The lower-bound check in step 2 still covers a mistake in that order.

### Token

GitHub's [workflow trigger docs](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow) say that events caused by `GITHUB_TOKEN` "will not create a new workflow run", with two exceptions. `workflow_dispatch` and `repository_dispatch` always run. `pull_request` `opened`, `synchronize` and `reopened` runs are created in an approval-required state. So on a release PR or bump PR opened with `GITHUB_TOKEN`, the required checks wait for a maintainer to approve them before they can report and the PR can merge. hashbrown's release PR #730 was opened by `github-actions[bot]`, and a maintainer force-pushed to it twice before it merged with passing checks. With the App from decision 5, both workflows authenticate with an installation token from `actions/create-github-app-token`, and the checks start on their own.

A tag pushed with `GITHUB_TOKEN` starts no workflows. That is one reason `release.yml` creates the tag and the GitHub release itself, rather than leaving the release to a workflow triggered by the tag.

### Guards

- `.github/workflows/release-tag-guard.yml` runs on every pushed tag matching `v*`. It fails when the tag is not `vX.Y.Z` or when the `Cargo.toml` at the tag disagrees with it. It cannot undo a bad tag, but it makes the mismatch visible. Its purpose is to catch tags made by hand. With the tag ruleset from decision 6, it is a backstop.
- Lockfile drift needs no new check. The existing `--locked` gates already fail a PR whose lockfiles disagree with the workspace version.

### `edgezero --version`

Add `version` to the `#[command(...)]` attribute at `crates/edgezero-cli/src/args.rs:14`. Clap then prints `CARGO_PKG_VERSION`. A unit test asserts that the output equals `env!("CARGO_PKG_VERSION")`. It is the quickest check that a build reflects its tag.

## Gotchas

- **Unbumped window.** Between the release PR merging and the `Start <N> development` PR merging, `main` says `V` while it moves past the tag. Merge the bump PR before anything else. If a run of `release.yml` triggered by a later push to `main` sees that `v<V>` already exists and points at an earlier commit, that is expected, and the run does nothing.
- **Prerelease versions and version requirements.** A requirement like `"1.1"` does not match `1.2.0-dev` ([Cargo book, pre-releases](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html)). Every internal dependency is a path dependency with no version requirement, so nothing inside the repo changes. Cargo also checks a `version` key written next to `git` against the dependency's manifest. A user who writes `{ git = "...", branch = "main", version = "1.1" }` would therefore get an error on a `1.2.0-dev` `main`. That consequence is inferred from the Cargo book and not tested. Users who pin a tag are unaffected. The deploy and generator docs should show tag pins without a `version` key.
- **Irregular tags.** `ts-axum-rc-20261111` and the `v0.0.12-rc-*` tags exist. Every "latest release" lookup filters to `^v[0-9]+\.[0-9]+\.[0-9]+$`.
- **`v1.0.0` keeps saying `0.1.0`.** The tag guard checks only new tags, so it never reads `v1.0.0`.

## Follow-ups

- **Pin the generator.** With the version trustworthy, `edgezero new` can write `tag = "v<CARGO_PKG_VERSION>"` into the git fallback for a release build and `branch = "main"` for a `-dev` build. A generated project would then build against the EdgeZero that scaffolded it.
- **Publish to crates.io.** The blockers in the `Cargo.toml:20-28` comment are unchanged.

## Verification

- `set-version.sh 1.1.0-dev` on a clean tree with an empty `CARGO_HOME`: `git diff --stat` lists `Cargo.toml` and the six lockfiles, and every `--locked` CI gate passes.
- `set-version.sh 1.1.0` on a copy of `main`: the changelog has the new section and an empty `## Unreleased`, and running the script again changes nothing.
- Workflows, on a fork with a throwaway version:
  - after the merge, the tag points at the squash commit on `main`.
  - the release notes match the changelog section.
  - required checks run on the bump PR.
  - re-running each workflow after it succeeds changes nothing.
- `edgezero --version` prints the manifest version (unit test, plus one manual run on the built binary).
