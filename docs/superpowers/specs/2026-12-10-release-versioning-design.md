# Release Versioning: Tags Match the Cargo Version

## Goal and scope

At every release tag, the workspace version in `Cargo.toml` must equal the tag. Right after a release, `main` moves to the next development version. If a user pins `IABTechLab/edgezero/.github/actions/deploy-fastly@v1.1.0`, adds a git dependency with `tag = "v1.1.0"`, or runs `edgezero --version` on a build of that tag, they see `1.1.0`. A build of `main` between releases reports `1.2.0-dev`. Release candidates follow the same rule: the tag `v1.1.0-rc.1` points at a commit whose manifest says `1.1.0-rc.1`.

The same steps must work for projects built on EdgeZero. Trusted Server has the same problem today: its workspace version is `0.1.0` at its `v1.0.0` tag. So the release steps ship as composite actions next to the deploy actions. A downstream project pins them the same way it pins `deploy-fastly`.

In scope:

- Five composite actions under `.github/actions/`. Any Cargo workspace with one shared version can call them:
  - `set-workspace-version` sets the version everywhere Cargo records it.
  - `open-release-pr` opens the release PR.
  - `finish-release` runs after the release PR merges. It tags the merge commit, can create the GitHub release, and opens the next development-version PR.
  - `tag-prerelease` tags a release candidate from a snapshot of a branch.
  - `verify-release-tag` fails a tag-triggered job whose tag disagrees with the manifest.
- EdgeZero's own workflows that call those actions.
- `edgezero --version`.
- A release GitHub App, `release` and `release-candidate` environments that only `main` can use, and two tag rulesets.
- A guide for downstream projects, with Trusted Server as the worked example.

Out of scope:

- Publishing to crates.io. The owner does not want it. `publish = false` stays, and the comment at `Cargo.toml:21-27` keeps listing what blocks publishing.
- Generating changelog text from commit messages. The changelog is hand-written prose and stays that way.
- Releases from maintenance branches. Every release, patch releases included, comes from the base branch (decision 3).
- Immutable releases. The owner chose not to enable them (decision 6).
- The version of `crates/edgezero-test-harness`. It is a separate workspace that nothing consumes.
- Moving, recreating or deleting existing tags.
- Pinning the `edgezero new` git fallback to a tag.
- Trusted Server's adoption PR. This spec shows how adoption would work, and Trusted Server's owners make that change.
- Updating a downstream project's EdgeZero pin when EdgeZero releases.

The last two items are listed under follow-ups.

## Decisions

The owner settled these on 2026-12-11. Each entry gives the answer, then the reason.

1. **Approach: the composite actions in this spec.** The owner chose "Yes, as recommended". `main` moves to a development version after each release, and nothing is published to crates.io. The alternative was the hashbrown setup, release-plz with `git_only = true`, where `main` keeps the last released version until the next release PR. It has no development-version bump, and the survey below explains why it fits EdgeZero less well. Downstream reuse widens the gap: Trusted Server's publisher rejects annotated tags, and the one release-plz tag I looked at (hashbrown's `v0.17.2`) is annotated.
2. **First aligned version: `1.1.0-dev`,** set in the first implementation PR (part of the same answer). `v1.0.0` stays as published, with `0.1.0` in its manifest. Users pin that tag, and moving it would change what their pins resolve to. Each downstream project picks its own first version; Trusted Server's is discussed below.
3. **Development version scheme: after releasing `X.Y.Z`, `main` becomes `X.(Y+1).0-dev`** (part of the same answer), the way Bevy does. The next release's size is unknown at that point, and a minor release is the common case. The release PR sets an explicit version, so a patch or a major release is one input away. A patch release comes from the base branch and ships everything merged since the previous tag. After `v1.1.0`, `main` says `1.2.0-dev`. Releasing `1.1.1` moves it to `1.1.1` and then back to `1.2.0-dev`. Once `v1.2.0` exists, `1.1.1` can no longer be released. Maintenance branches are out of scope. nushell's alternative is a plain patch bump with no suffix (`0.117.1`). It reads like a real release, and that is the confusion the `-dev` suffix exists to prevent.
4. **Release candidates: a snapshot of any branch, tagged `v` plus a prerelease version.** The owner chose "Add an RC path now", picked "Snapshot any branch", and added: "previous tags without v should be ignored. tags should always have v". `tag-prerelease` commits a candidate version such as `1.1.0-rc.1` or `1.1.0-rc-axum.202612.1` on top of a branch tip, in a commit that only the tag points to. The branch keeps its `-dev` version and needs no PR. This replaces the hand-made `v0.0.12-rc-*` tags on integration branches. Every new tag starts with `v`. Earlier tags without one, such as `ts-axum-rc-20261111`, are ignored by every lookup. A candidate uses the release App to get past the creation ruleset, so each candidate run waits for a named reviewer's approval of the exact commit it will snapshot. The owner chose "Approve each candidate" over limiting the branches or accepting the risk. Candidate commits stay on no branch, so candidates create no GitHub release, and Trusted Server does not adopt them for now. Its release build refuses tags on commits outside every branch (see below). The owner chose "Keep tag-only, defer TS" over also pushing a branch for each candidate.
5. **GitHub App: create one for EdgeZero releases.** The owner chose a GitHub App with two tag rulesets. An org admin creates it. Its client ID and private key live in two environments whose deployment-branch policy admits only `main`, so no other branch can mint its token. `release` serves the release workflows. `release-candidate` serves the candidate workflow and also requires a reviewer's approval for every run (decision 4). Without an App, a maintainer would have to approve the CI runs on every release PR and bump PR, and a tag pushed with `GITHUB_TOKEN` starts no workflows (see Token below). Every action takes the token as an input, so this choice changes no action code.
6. **Tag rulesets: two rulesets on `refs/tags/v*`, without immutable releases.** The owner chose "App + 2 rulesets, not immutable". Bypass actors apply to a whole ruleset, so the rules are split in two:
   - **Creation.** Only the release App may create `v*` tags. It is the ruleset's only bypass actor.
   - **Update and deletion.** Nobody may move or delete a `v*` tag. This ruleset has no bypass actors.

   This decision depends on decision 5. With the App as the only bypass actor, the creation ruleset would also block a `GITHUB_TOKEN` tag push. The update-and-deletion ruleset matters because downstream projects run these actions, with their own write tokens, from an EdgeZero tag. A moved tag would run different scripts under the same pin.
7. **Changelog: switch to Keep a Changelog headings and relabel today's section as `1.0.0`.** The owner chose "Relabel as 1.0.0". The headings become `## [Unreleased]` and `## [X.Y.Z] - YYYY-MM-DD`. Trusted Server already uses them, so one changelog step serves both projects.
   - Today `CHANGELOG.md` is byte-identical at `v1.0.0` and at `main` (`f944f784`), and its only heading is `## Unreleased`.
   - The repository tree at `main` differs from `v1.0.0` only by the serde bump from #583, in five lockfiles: three `version` lines and three `checksum` lines in each. So that section describes `1.0.0`.
   - The first implementation PR renames it to `## [1.0.0] - 2026-12-07` and adds an empty `## [Unreleased]` above it. If `CHANGELOG.md` has changed since `v1.0.0` by then, only the `v1.0.0` text moves under `[1.0.0]`, and later additions stay under `[Unreleased]`.
   - `scripts/check_outbound_docs_contract.mjs` finds its changelog table by the `### Platform resource metadata` heading, so the rename does not affect it.
   - The link text "Unreleased migration table" at `docs/guide/adapters/overview.md:91` then names `1.0.0`.

## Where things stand

| Fact | Evidence |
| --- | --- |
| The workspace version has been `0.1.0` at every tag from `v0.0.1` to `v1.0.0` | `[workspace.package] version` at `Cargo.toml:29`, read at each tag |
| Ten crates inherit it | `version = { workspace = true }` in each `crates/*/Cargo.toml` except the test harness |
| Release tags are lightweight. A maintainer created each one from the GitHub Releases page, targeting `main` | `git cat-file -t v1.0.0` returns `commit`; `gh release view v1.0.0` |
| Every `vX.Y.Z` tag except `v0.0.5` is an ancestor of `main` | `git merge-base --is-ancestor <tag> origin/main` for each tag |
| Seven candidate tags exist: `v0.0.12-rc-axum.202611.1` to `.3`, `v0.0.12-rc-identity.202611.1`, `v0.0.12-rc-records.202611.1` and `.2`, and `ts-axum-rc-20261111`. None is on `main`, none has a GitHub release, and each says `0.1.0` | `git ls-remote --tags origin`, `git merge-base --is-ancestor`, `gh release list` |
| Six lockfiles record the versions of root-workspace members | root, `examples/app-demo`, `examples/geo-kv-prototype`, `examples/geo-spin-loader`, `crates/edgezero-test-harness/fixtures/reusable-app`, `crates/edgezero-test-harness/fixtures/request-fidelity` |
| CI already rejects a lockfile that disagrees with the manifest | `--locked` gates in `.github/workflows/format.yml` and `.github/workflows/test.yml` cover all six |
| `edgezero --version` fails | `#[command(name = "edgezero", about = "EdgeZero CLI")]` at `crates/edgezero-cli/src/args.rs:14` has no `version`; the binary prints `unexpected argument '--version'` |
| `edgezero new` outside a checkout tracks `main` | The git fallbacks at `crates/edgezero-cli/src/generator.rs:302` and `:339` carry no `tag` or `rev` |
| Users pin the deploy actions by ref | `uses: IABTechLab/edgezero/.github/actions/deploy-fastly@<ref>` in `docs/guide/deploy-github-actions.md` |
| `main` requires a PR, linear history and passing checks, with no bypass actors | the `main` ruleset (`deletion`, `non_fast_forward`, `pull_request`, `required_linear_history`, `required_status_checks`) |
| Nothing protects tags | `gh api repos/IABTechLab/edgezero/rulesets` lists two rulesets, both `"target":"branch"`; `gh api repos/IABTechLab/edgezero/immutable-releases` returns `{"enabled":false,...}` |
| The pinned actionlint rejects `concurrency.queue` | actionlint 1.7.7 (`ACTIONLINT_VERSION` in `deploy-action.yml`) reports `unexpected key "queue" for "concurrency" section` |

Trusted Server, read at `c4eb9e7` on 2026-12-10 and 2026-12-11:

| Fact | Evidence |
| --- | --- |
| Its workspace version is `0.1.0` at its `v1.0.0` tag, and all eleven members inherit it | `[workspace.package] version` in its root `Cargo.toml` |
| It pins EdgeZero by tag | `edgezero-* = { git = "https://github.com/IABTechLab/edgezero", tag = "v1.0.0" }` in its root `Cargo.toml` |
| `release.yml` runs on pushes to `main` and on `v*` tags. Its `build` job calls the reusable `release-build.yml`, whose `checks` job runs first | `release.yml` lines 4-7 and 14-15; `release-build.yml` line 60 (`needs: checks`) |
| Publication is switched off. The `release` job runs only when `vars.RELEASE_PUBLICATION_ENABLED == 'true'`, no repository variable sets it, and the `v1.0.0` tag run skipped signing and the release | `release.yml` line 21; `publish.mjs` line 74; `gh api .../actions/variables` returns `{"total_count":0}`; run 47966086977 |
| Its publisher requires a lightweight tag at the source commit, accepts any semver tag including prereleases, and refuses to run if a release or draft for the tag exists | `scripts/release/publish.mjs`: the `semverTag` pattern at lines 19-20, "Phase 1 requires a lightweight tag at SOURCE_COMMIT", and "Release or draft already exists" at line 210 |
| A test requires every `uses:` line in `release-build.yml` and `release.yml` to match `actions/<name>@v<N>` | `scripts/release/phase1.test.mjs` lines 155-159, run by `release-build.yml` line 23 |
| Its changelog uses Keep a Changelog headings `[Unreleased]`, `[1.2.0]`, `[1.1.0]` and `[1.0.6]` down to `[1.0.0]`, followed by link reference definitions | `CHANGELOG.md` lines 8-253 and 259-268 |
| Its open PR #1799 renames `## [Unreleased]` to `## [1.0.0]` and the older sections to `0.0.x`, and leaves no `## [Unreleased]` heading | `gh pr diff 1799 --repo IABTechLab/trusted-server` |
| Its second lockfile sits inside a root-workspace member, so Cargo never reads it, and Dependabot does not update it | `crates/trusted-server-openrtb-codegen/Cargo.lock`; `cargo metadata` there reports the repository root as `workspace_root`; `dependabot.yml` lines 8-9 configure cargo only at `/` |

## How other Rust projects do it

None of the projects below derives the Cargo version from the tag. Each one commits the version to `Cargo.toml` and then creates the tag from that commit, or checks the tag against it. Where they differ is who writes that commit and what `main` says between releases. I read each project's repository on 2026-12-10.

| Project | How the version gets bumped | `main` between releases |
| --- | --- | --- |
| [hashbrown](https://github.com/rust-lang/hashbrown/blob/main/.github/workflows/release-plz.yml) | release-plz runs on every push to `main` and keeps a `chore: release vX.Y.Z` PR open. After that PR merges, release-plz publishes to crates.io and then creates an annotated `vX.Y.Z` tag and the GitHub release. | the last release (`0.17.2`) |
| [uv](https://github.com/astral-sh/uv/blob/main/.github/workflows/release-prepare.yml) | A maintainer dispatches `release-prepare.yml`. It runs `scripts/release.sh`, which bumps the version with rooster, then opens a "Bump version" PR with an app token. After it merges, a maintainer dispatches `release.yml`, which reads the version from the manifest and runs `gh release create`. | the last release |
| [ripgrep](https://github.com/BurntSushi/ripgrep/blob/master/.github/workflows/release.yml) | The maintainer commits the version and pushes the tag. The release workflow fails if `Cargo.toml` disagrees with the tag. | the last release |
| [wasmtime](https://github.com/bytecodealliance/wasmtime/blob/main/.github/workflows/release-process.yml) | A monthly cron cuts a `release-<version>` branch, such as `release-52.0.0`, and opens "Bump Wasmtime to N+1" against `main`. | `53.0.0-dev`, one major ahead of the release in progress |
| [Bevy](https://github.com/bevyengine/bevy/blob/main/.github/workflows/post-release.yml) | A maintainer dispatches `post-release.yml`. It runs `cargo release <next>-dev --no-publish --no-tag --no-push` and opens "Bump Version after Release". | `0.20.0-dev`. The bump is manual and has fallen behind: `0.20.0` shipped on 2026-10-08 and `main` still says `0.20.0-dev`. |
| [nushell](https://github.com/nushell/nushell/pull/19512) | A "bump to dev version" PR follows each release. | `0.117.1`, a patch bump with no suffix |

wasmtime's version tool explains the `-dev` convention: "Development on `main` always happens on a `-dev` version so that it's clear the version is unreleased and unreleasable."

The tools:

- **release-plz** is what hashbrown uses. Version 0.3.151 added `git_only = true`, which reads the previous version from git tags rather than crates.io. Version 0.3.152 made it consider `publish = false` packages. Four things count against it here.
  - It has no development-version bump. From its code, a `-dev` version on `main` would most likely produce a `1.1.0-dev.1` release PR rather than `1.1.0`.
  - A ten-crate workspace needs its single-tag recipe to get one `v` tag. The code doesn't settle how that recipe combines with `git_only`.
  - It writes the changelog from commit messages. The changelog it generated for hashbrown's release PR #730 lists "Merge pull request #754 from malezjaa/add-josh-sync", and EdgeZero's changelog is hand-written prose.
  - It works on one Cargo workspace. I expect the five nested lockfiles to need a separate step. I have not tested that.
- **cargo-release** can set the shared workspace version and stamp the changelog with `pre-release-replacements`. Since 0.23 it also runs on `publish = false` crates.
  - It once supported `-dev` versions. Version 0.18 made that opt-in, saying a `-dev` `main` makes it harder for crates.io dependents to `[patch]` in a version from git, and 0.22 removed it. EdgeZero has no crates.io dependents, so that reason does not apply.
  - Its default flow commits, tags and pushes from a maintainer's machine. The `main` ruleset rejects that push, and a squash merge would leave the tag on a commit that is not on `main`.
  - Bevy uses it only to set the version. For EdgeZero that job is one line in `Cargo.toml` plus a lockfile refresh.
- **release-please** cannot be used. Its `cargo-workspace` plugin rejects `version.workspace = true` ([googleapis/release-please#2111](https://github.com/googleapis/release-please/issues/2111), still open).
- **dist** builds artifacts when a tag is pushed and never changes versions. It ignores `publish = false` packages unless they set `dist = true`. EdgeZero ships no binaries, so dist has nothing to do here.

The design below follows wasmtime and Bevy for what `main` says between releases. It follows hashbrown and uv in creating the tag only after the release commit is on `main`, from the version in that commit. uv also opens its version PR from a dispatched workflow with an app token, as decision 5 does. The bump to the next development version happens in the same run as the tag, so it can't fall behind the way Bevy's did. The design is bash scripts in five composite actions, with no release tool to install or configure.

## Why the version cannot come from the tag at build time

Cargo reads the package version from the manifest. It has no hook that computes the version from git. [rust-lang/cargo#6583](https://github.com/rust-lang/cargo/issues/6583), which asks for a way to set the package version dynamically, has been open since 2019 and needs an RFC. Cargo also does not apply a version that CI rewrites before a build to the tagged tree. That tree is what EdgeZero's users get. A git dependency at `tag = "v1.1.0"` resolves the package from the commit's own `Cargo.toml`. A workflow that uses `deploy-fastly@v1.1.0` runs the action files from that commit. If CI set the version only while building release artifacts, every one of those users would still see the old version. So the tagged commit has to contain the version. The release process writes the version first and then checks the tag against it. It never derives the version from the tag.

## Design

### Version lifecycle

```
main  1.1.0-dev ─ feature PRs ─ "Release v1.1.0" PR ─┬─ "Start 1.2.0-dev development" PR ─ 1.2.0-dev ─ ...
          │                                          │
          │                                    tag v1.1.0
          │                               (on the merge commit)
          └─ o "Prerelease v1.1.0-rc.1"  (commit only the tag points to)
             tag v1.1.0-rc.1
```

A release costs two PRs. The `main` ruleset requires a PR for every change, and a squash merge gives the release commit a new SHA. So the tag can only be created after the release PR merges, from the commit that landed on `main`. A candidate costs no PR, because its commit is never added to a branch.

### Versions and tags

- A **release version** is `X.Y.Z`, each part a number without leading zeros.
- A **development version** is `X.Y.Z-dev`. Only branches carry one. No tag does.
- A **prerelease version** is `X.Y.Z-rc`, optionally followed by `-<label>` parts made of lowercase letters and digits, then one or more `.<number>` parts without leading zeros. `1.1.0-rc.1` and `1.1.0-rc-axum.202612.1` are prerelease versions. `1.1.0-rc`, `1.1.0-rc.01` and `1.1.0-beta.1` are not.
- A **release tag** is `v` followed by a release version. A **prerelease tag** is `v` followed by a prerelease version.
- Cargo orders them as semver does: `1.1.0-dev` < `1.1.0-rc.1` < `1.1.0`.
- "The newest release tag" means the greatest remote tag matching `^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$`, compared part by part as base-10 numbers. Prerelease tags, tags with leading zeros and tags without a leading `v` never count.

### The actions

The actions live next to the deploy actions, so a downstream project pins them the same way, for example `IABTechLab/edgezero/.github/actions/finish-release@<sha or tag>`. Each action keeps its scripts in its own `scripts/` directory. Code they share lives in `.github/actions/version-core/scripts/`, the way the deploy actions share `deploy-core`. Scripts find that library relative to their own path, so they also run from a plain checkout. They write step outputs with `deploy-core`'s `append_output`. Their environment variables use the `EDGEZERO__VERSION__` prefix, because `EDGEZERO__RELEASE__` already belongs to the application-release actions.

| Action | Inputs | What it does |
| --- | --- | --- |
| `set-workspace-version` | `version`, `changelog` (default `CHANGELOG.md`, empty to skip) | Checks everything first, then writes the version, refreshes lockfiles and, for a release version, starts the changelog section. Output: `version` |
| `open-release-pr` | `version`, `github-token`, `base-branch` (default `main`), `changelog`, `git-user-name`, `git-user-email` | Checks the version against the base branch and existing tags, runs `set-workspace-version`, pushes `release/v<version>` and opens the PR. Output: `pr-url` |
| `finish-release` | `github-token`, `create-release` (default `true`), `base-branch`, `changelog`, `git-user-name`, `git-user-email` | Tags the release commit, can create the GitHub release, and opens the next development-version PR. Outputs: `version`, `tag`, `tag-created`, `next-version-pr-url` |
| `tag-prerelease` | `version`, `branch`, `source-sha`, `github-token`, `git-user-name`, `git-user-email` | Commits a prerelease version on top of an approved commit of the branch and pushes only a tag for the new commit. Outputs: `tag`, `commit` |
| `verify-release-tag` | `tag` (default `${{ github.ref_name }}`) | Fails unless the tag is a release or prerelease tag and the checked-out workspace version equals it |

A maintainer can also run `.github/actions/set-workspace-version/scripts/set-workspace-version.sh <version>` from a checkout.

### What a calling repository needs

The actions work in any repository that meets these conditions:

- Every member of the root workspace inherits `version = { workspace = true }` from one `[workspace.package] version`. The actions fail and name every member that reports a different version.
- Every release and prerelease tag is a lightweight tag that starts with `v`.
- The changelog uses Keep a Changelog headings and has a `## [Unreleased]` heading, or the caller passes `changelog: ''`. Link reference definitions are optional. When an `[Unreleased]:` definition exists, it must have the form `<base>/compare/<ref>...HEAD`.
- The job provides `git`, `curl` and `jq`. The four actions that write a version also need `cargo`, which the calling job sets up the same way its other jobs do. `verify-release-tag` needs only `bash` and `awk`. The actions install nothing.
- The token is passed to the action as an input, never interpolated into a `run:` script.
- The checkout uses `persist-credentials: false`. The actions fail if any `http.*.extraheader` is already configured.
- The token can write contents, and pull requests for `open-release-pr` and `finish-release`. It must be an App token when the caller's own workflows have to start on the new tag or on the new PRs. When the token is `GITHUB_TOKEN`, the repository setting **Allow GitHub Actions to create and approve pull requests** must be on. New personal repositories have it off, and organization repositories inherit the organization's setting.
- `base-branch` is the branch every release comes from. Maintenance branches are not supported (decision 3).
- `open-release-pr` and `tag-prerelease` run in a concurrency group of their own, and `finish-release` in another, each with `cancel-in-progress: false`.
- A caller of `tag-prerelease` resolves `source-sha` in a job without secrets, before the approval-gated job, and runs the action from its checkout of the base branch.

### Remote access and credentials

The actions never read local tags. A default `actions/checkout` is shallow and fetches no tags, so a check against local tags would pass without checking anything. The actions list tags with `git ls-remote --tags origin`. To read the manifest at a tag or branch, they fetch that one ref with `--depth 1` and read the file from it. To read the manifest at a commit, they fetch that commit by SHA with `--depth 1`. The GitHub REST API is used only for pull requests and releases.

Every `ls-remote`, `fetch` and `push` authenticates with the token the action receives, because a private repository refuses even reads without it:

- The token travels as `AUTHORIZATION: basic <base64 of x-access-token:<token>>`, set as `http.<server-url>/.extraheader` through the `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0` and `GIT_CONFIG_VALUE_0` environment variables of that one git command. It never appears in a command's arguments or in `.git/config`. The `<server-url>` scope comes from `GITHUB_SERVER_URL`, so git sends the header to no other host.
- Before the first git command, each action registers both the token and the encoded header value with `::add-mask::`, so a git error or trace output prints neither.
- Each action fails before its first remote command if `git config --get-regexp '^http\..*extraheader$'` finds a header. A leftover header from a checkout without `persist-credentials: false` would otherwise send two `Authorization` headers.
- REST calls pass the token to `curl` on standard input, `printf 'Authorization: Bearer %s\n' "$token" | curl --header @- ...`, as `require-github-environment` does.

Pull-request lookups filter with `head=<owner>:<branch>`, where `<owner>` comes from `EDGEZERO__VERSION__REPOSITORY`. GitHub ignores a `head` filter without the owner and returns every open PR. The actions also check `head.ref` and `head.repo.full_name` in each returned PR.

### `set-workspace-version`

This is the only code that writes the version. It checks everything before it writes anything, so a failed run leaves the tree unchanged.

1. **Validate.** It rejects anything that is not a release, development or prerelease version.
2. **Preflight.** It reads the current workspace version `W`, then:
   - it fails unless every member from `cargo metadata --no-deps` inherits its version: the `[package]` section of its manifest has `version.workspace = true` or `version = { workspace = true }`. A member with a literal version, even one equal to `W`, would keep it after the write. It names each member that doesn't inherit.
   - it fails unless every member reports `W`, naming each one that doesn't.
   - for a release version `X.Y.Z` with a changelog, it fails if `## [Unreleased]` is missing. If `## [X.Y.Z]` already exists, it fails unless `W` already equals `X.Y.Z`, which means a re-run. It also fails when an `[Unreleased]:` link definition exists but does not end in `/compare/<ref>...HEAD`.
3. **Write.** It rewrites the `version` line under `[workspace.package]` in the root `Cargo.toml`. It finds that line by tracking section headers line by line. A pattern that spans brackets fails on Trusted Server's manifest, where `authors = []` sits before `version` in the same section. It writes the result to a temporary file and moves it into place, because `sed -i` takes different arguments on GNU and BSD. It fails if the section or the line is missing.
4. **Check members.** Every member must now report the new version.
5. **Refresh lockfiles.** It considers every tracked `Cargo.lock` with a path entry for a member, meaning an entry with that member's name and no `source` line. If the lockfile's directory is a workspace root, it runs `cargo metadata --format-version 1` there, without `--offline`. A directory is a workspace root when the `workspace_root` that `cargo metadata --no-deps` reports there equals the directory, both resolved with `pwd -P`. On macOS the temporary directory is a symlink, and `cargo metadata` reports the resolved path. Any other lockfile gets a warning that names it and is skipped, because Cargo never reads it.
6. **Cut the changelog** for a release version. It adds `## [X.Y.Z] - <date>` below `## [Unreleased]`. The changelog entries above it move into the new section, and `## [Unreleased]` is left empty. The date comes from `EDGEZERO__VERSION__RELEASE_DATE` when that is set, and from today's UTC date otherwise, so tests can fix it. If `## [X.Y.Z]` already exists, the preflight has already established a re-run, and the step does nothing. When the file has an `[Unreleased]: <base>/compare/<prev>...HEAD` definition, the cut rewrites it to `<base>/compare/vX.Y.Z...HEAD` and adds `[X.Y.Z]: <base>/compare/<prev>...vX.Y.Z` directly below it. Development and prerelease versions leave the changelog unchanged.

If step 5 fails, for example on a network error, steps 3 and 4 have already written the new version. A re-run passes the preflight, because every member now reports the new version, and finishes steps 5 and 6.

Trials of steps 3 to 5, run by hand:

- **EdgeZero.** On `main` at `aecf3dbf` with `1.1.0-dev`, the member-name rule picked the same six lockfiles listed above, each one its own workspace root. The diff was the one `Cargo.toml` line plus 40 `version =` lines across those lockfiles, with no other changes.
- **Without `--offline`.** With an empty `CARGO_HOME`, as on a fresh CI runner, `cargo metadata --offline` failed in `examples/geo-spin-loader` (`no matching package named 'anyhow' found`). Without `--offline` it downloaded the packages and changed only the three member version lines.
- **Trusted Server.** On a clone at `c4eb9e7`, the bump changed one `Cargo.toml` line and 11 lines in the root lockfile. The codegen lockfile is not a workspace root, so the step skipped it. Maintainers regenerate that file by hand when they need it.

In EdgeZero the action must not touch the following files. They hold the versions of generated applications and test fixtures, not EdgeZero's own:

- `crates/edgezero-cli/src/templates/root/Cargo.toml.hbs:14`
- `crates/edgezero-cli/src/templates/root/edgezero.toml.hbs:6`
- `crates/edgezero-adapter-spin/src/templates/spin.toml.hbs:5`
- the `version = "0.1.0"` fixtures in `crates/edgezero-cli/src/config.rs` and `crates/edgezero-core/src/manifest.rs`
- the fixture manifests under `crates/edgezero-test-harness/fixtures/`

A repo-wide search and replace of `0.1.0` would break all of them.

### `open-release-pr`

It runs from a manually dispatched workflow. It fails unless:

- `version` is a release version.
- it is greater than the newest release tag.
- the tag `v<version>` does not exist.
- the base branch's current version, read from the remote, is a development version. This rejects a dispatch after the release PR merged but before its tag exists, and a dispatch while the `Start <N> development` PR is still open.

Then:

1. It records the SHA of `release/v<version>` on the remote, or that the branch is absent.
2. If an open PR from `<owner>:release/v<version>` exists, it returns that PR's URL and changes nothing.
3. Otherwise it branches from the base branch's tip and runs `set-workspace-version`.
4. It commits as `Release v<version>`. The commit author defaults to `github-actions[bot]`, and the caller can override it with the `git-user-name` and `git-user-email` inputs.
5. It pushes the branch with `--force-with-lease=refs/heads/release/v<version>:<the SHA from step 1>`, where an empty value means the branch must still be absent. Then it opens a PR titled `Release v<version>`, with the new changelog section as its body.
6. If the push is rejected, or GitHub answers the PR request with 422, it looks for the open PR again. If it finds one, it returns that PR's URL. Otherwise it fails.

Maintainers edit the changelog section in that PR as needed and squash-merge it.

The action owns its branches: `release/v<version>` here, and `release/start-<N>` in `finish-release`. If an earlier run pushed the branch but failed to open the PR, a re-run replaces the branch and opens the PR. Once a PR is open, a later run returns its URL and doesn't push. The lease also covers two runs that overlap: if the other run pushed or opened the PR after step 1, this run's push is rejected and nothing is overwritten. EdgeZero's workflow also serializes these runs in a concurrency group.

### `finish-release`

It runs on pushes to the base branch that change `Cargo.toml`, in a concurrency group that does not cancel runs in progress. Every step does nothing if its result already exists.

1. **Check the trigger.** `GITHUB_EVENT_NAME` must be `push`, `GITHUB_REF` must be `refs/heads/<base-branch>`, and the checked-out `HEAD` must equal `GITHUB_SHA`. Otherwise the run fails before it touches the remote.
2. **Read the versions.** It reads `V` from the checked-out tree, and the base branch's current version `B` from the remote.
   - If `V` is a prerelease version, the run fails, because no branch should carry one.
   - If `B` is a release version, `v<B>` does not exist, and `B` differs from `V`, the release of `B` has not finished, and this run fails with a message that names `B`. Every run makes this check, whatever its own `V`. So a retried older run, whether its tree says a development version or an earlier release, can't succeed while a newer release waits. A run that was already in progress when the release PR merged can fail here too, while the release run still waits in the concurrency group. That failure is expected, and a re-run after the release run finishes passes. When `B` equals `V`, the run continues, and step 3 decides whether this push is the release.
   - If `V` is a development version, there is nothing to release, and the run stops.
3. **Tag.**
   - If `v<V>` already exists, the `Cargo.toml` at that tag must say `V`, or the run fails. A matching tag means an earlier run got this far, so the step is done.
   - If the tag is absent, `V` must be greater than the newest release tag, or the run fails. That check stops `main` at `0.1.0` today from producing a `v0.1.0` tag.
   - The push must also be the one that set `V`. The action reads the push's `before` commit from `GITHUB_EVENT_PATH`, fetches it, and fails unless its workspace version differs from `V`. `before` is the base branch tip before the push, so this holds whether the release PR was squashed, rebased with several commits, or merged with a merge commit. A re-run keeps the same event and passes too. Without this check, a later commit that changes `Cargo.toml` before the release run has tagged would get the tag. The failure message names `V` and says to re-run the release push's run. A `before` of all zeros fails.
   - Then it creates a lightweight tag `v<V>` at `GITHUB_SHA` and pushes it.
4. **GitHub release.** When `create-release` is `true` and no release exists for `v<V>`, it creates one with the changelog section for `V` as its notes. If GitHub answers 422, it checks again and accepts a release that now exists. Trusted Server passes `false`, because its own publisher creates the release with the signed binaries and refuses to run if one exists.
5. **Next development version.** The next version `N` is `MAJOR.(MINOR+1).0-dev` of `V`. It records the remote SHA of `release/start-<N>`, then reads the base branch's current `Cargo.toml` from the remote. If that no longer says `V`, or an open PR from `<owner>:release/start-<N>` exists, it does nothing. Otherwise it branches from the base branch's tip, runs `set-workspace-version <N>`, commits, pushes with the lease from `open-release-pr`, and opens a PR titled `Start <N> development`. A rejected push or a 422 gets the same second lookup as in `open-release-pr`.

**Recovering a release run.** With the default queue, a concurrency group keeps one pending run and cancels an older pending run when a new one arrives. A release run that was cancelled while it waited, or that failed, is recovered by re-running that run. Its event is still the release push, so step 3 passes. Until then, every later run on the base branch, and every retried older run, fails at step 2 or 3 with a message naming the version, and `open-release-pr` refuses to start the next release. GitHub's `queue: max` would keep every pending run, but the pinned actionlint 1.7.7 rejects that key. The workflows can adopt it after an actionlint upgrade.

### `tag-prerelease`

It runs from a manually dispatched workflow with two jobs, dispatched on the base branch:

- **Resolve.** The first job has no environment, no secrets and read-only access. It resolves the `branch` input to a commit SHA and writes the branch, the SHA and the requested version to the job summary.
- **Tag.** The second job needs the first. It runs in the `release-candidate` environment, which admits it because the workflow's ref is `main`, and holds it until a named reviewer approves. It passes the resolved SHA to the action as `source-sha`. The reviewer approves that exact commit, and a branch that moves while the job waits doesn't change what gets tagged.

The action fails unless:

- `version` is a prerelease version.
- the `X.Y.Z` part of `version` is greater than the newest release tag.
- the manifest at `source-sha` says a development version.

If `v<version>` already exists, the run is done only when the tag's commit says `version` in its `Cargo.toml` and has exactly one parent, `source-sha`. That is a re-run of the same approval. Any other existing tag fails the run, which leaves the tag alone and says to choose a new candidate version. A tag made from another commit, by an earlier dispatch or a concurrent one, is never reported as this approval's result. Otherwise:

1. It fetches `source-sha` and adds it as a detached worktree in a new directory under `RUNNER_TEMP`. The caller's checkout, which holds the action's own files, is never switched. A branch that changes or deletes `.github/actions/` therefore can't replace the scripts the job runs.
2. In that directory it runs its own copy of `set-workspace-version`, found from the action's path, with the token removed from that command's environment. It leaves the changelog unchanged. Cargo still reads the snapshot's own configuration, such as `.cargo/config.toml`, while it runs there. The approval of that commit covers this.
3. It commits there as `Prerelease v<version>`, with the same author inputs as `open-release-pr`.
4. It creates the lightweight tag `v<version>` on that commit and pushes only the tag. If the push is rejected because the tag appeared in the meantime, it applies the existing-tag check above, parent included.

The tag's commit is on no branch. The branch keeps its development version, and later commits on it are unaffected. A git dependency at `tag = "v1.1.0-rc.1"` resolves through the tag as usual. Candidates create no GitHub release. Trusted Server's rehearsals got HTTP 403 when they created a draft release for a commit on no branch, and decision 4 keeps candidate commits off every branch.

A candidate publishes whatever the approved commit holds, and the release App lets it past the creation ruleset that stops writers from creating `v*` tags. Without a gate, any writer could turn unreviewed work into a `v…-rc…` tag. The approval required by the `release-candidate` environment is that gate. The reviewer sees the branch, the SHA and the version in the first job's summary before the tag exists, and the second job tags exactly that SHA. The tag rulesets still stop the tag from being moved afterwards.

### `verify-release-tag`

A tag-triggered job runs it as its first step. It fails when the tag is neither a release tag nor a prerelease tag, or when the checked-out workspace version differs from the tag without its `v`. It cannot undo a bad tag, but it stops a release built from one. With the creation ruleset from decision 6, it is a backstop.

### EdgeZero's workflows

EdgeZero calls its actions by local path (`./.github/actions/...`), so a change to an action runs in EdgeZero's own release before any downstream project pins it.

- `.github/workflows/release-prepare.yml` runs on `workflow_dispatch` with a `version` input and calls `open-release-pr`. Concurrency group `release-prepare`.
- `.github/workflows/release.yml` runs on pushes to `main` that change `Cargo.toml`, and calls `finish-release` with `create-release: true`. Concurrency group `release`.
- `.github/workflows/release-candidate.yml` runs on `workflow_dispatch` with `version` and `branch` inputs. Its resolve job records the branch's SHA, and its tag job, in the `release-candidate` environment, calls `tag-prerelease` with that SHA. Concurrency group `release-candidate`.
- `.github/workflows/release-tag-guard.yml` runs on pushed `v*` tags and calls `verify-release-tag`.

Every concurrency group uses `cancel-in-progress: false`. The three jobs that mint the App token:

- declare `environment: release` (`release-candidate` for the candidate job) and `if: github.ref == 'refs/heads/main'`.
- mint it with `actions/create-github-app-token`, narrowed with `permission-contents: write`, plus `permission-pull-requests: write` for `open-release-pr` and `finish-release`.
- install Rust from `.tool-versions` the way `test.yml` does.

### Repository settings

An org admin sets these up before the workflows merge:

- **The release App.** It has contents and pull-requests write access and is installed on `IABTechLab/edgezero`.
- **The `release` environment.** Its deployment-branch policy admits only `main`. It holds the variable `RELEASE_APP_CLIENT_ID` and the secret `RELEASE_APP_PRIVATE_KEY`.
- **The `release-candidate` environment.** The same branch policy, variable and secret, plus required reviewers: the maintainers who may approve a candidate.
- **Tag ruleset "Release tag creation".** Target `tag`, include `refs/tags/v*`, rule `creation`, with the App as its only bypass actor.
- **Tag ruleset "Release tags are permanent".** Target `tag`, include `refs/tags/v*`, rules `update` and `deletion`, with no bypass actors.

Immutable releases stay off (decision 6).

### Trusted Server as a downstream user

This section is based on reading Trusted Server's repository, plus the version-bump trial above. Nothing else here has been tested against it.

Adoption has to happen in this order:

1. **`## [Unreleased]` exists.** PR #1799, as written, removes it. If #1799 merges, the heading has to come back before adoption, because `set-workspace-version` fails without it.
2. **`main` moves to a development version first.** Trusted Server's `main` says `0.1.0`, below its `v1.0.0` tag, and Dependabot updates its cargo dependencies at `/`. Once `release-finish.yml` exists, every push to `main` that changes `Cargo.toml` runs `finish-release`, and on `0.1.0` that run fails. So `main` must say `X.Y.Z-dev` before `release-finish.yml` lands, or in the same PR. `X.Y.Z` must be above its newest tag and above every heading in its changelog. With today's changelog, whose headings run from `[1.0.0]` to `[1.2.0]`, that means `1.3.0-dev`. If #1799 merges first, the headings change, and the owners choose against the changelog as it is then.
3. **Publication decides who creates the GitHub release.** Its publisher runs only when `RELEASE_PUBLICATION_ENABLED` is `'true'`, and today nothing sets it. Until it does, a tag run only builds. With `create-release: false`, nobody creates the release. Either enable publication before the first release through these actions, or create the release by hand after the tag run. Don't create a draft in advance: the publisher refuses to run when a release or draft exists.

Its workflows:

- A new `release-prepare.yml` calls `IABTechLab/edgezero/.github/actions/open-release-pr@<edgezero sha or tag>`.
- A new `release-finish.yml` calls `finish-release` with `create-release: false` and an App token from its own `release` environment. The App token is what lets the tag push start Trusted Server's tag-triggered `release.yml`. Its publisher's lightweight-tag requirement is met, because `finish-release` creates lightweight tags.
- Trusted Server does not adopt `tag-prerelease` for now (decision 4). Its `checks` job refuses a tag whose commit is on no branch, with `Push $GITHUB_SHA to a branch before tagging it` (`release-build.yml` lines 47-57, enforced by the contract test at `phase1.test.mjs` lines 1932-1960). Its comment says draft creation failed with HTTP 403 in rehearsals when the tagged commit was on no branch. Candidate commits are on no branch by design, so Trusted Server keeps cutting its candidates as it does today until it settles a compatible strategy. Removing the guard would not settle the 403.
- `verify-release-tag` goes in `release-build.yml`'s `checks` job, which `build` already needs. `release.yml`'s `build` job is a reusable-workflow call and can't take a step. The `checks` job also runs on `main` pushes, and Trusted Server's hand-made candidate tags don't match its manifest, so the step runs with `if: ${{ startsWith(github.ref, 'refs/tags/v') && !contains(github.ref_name, '-') }}`. It needs only `bash`, and the `checks` job sets up Node only, which is enough.
- In the same PR, Trusted Server relaxes the `phase1.test.mjs` assertion that every `uses:` line matches `actions/<name>@v<N>`. Otherwise the EdgeZero action reference fails the test, and with it every release build.
- Its changelog keeps its link reference definitions. The cut maintains them.

### Versioning the actions

The actions ship inside EdgeZero's tags. Changes to their inputs or behavior go in EdgeZero's changelog under the same semver rules as the crates. A downstream project pins them by full commit SHA, which `check-action-pins.sh` accepts, or by tag. A SHA is the recommendation, because these actions receive write tokens and a SHA doesn't depend on the tag rulesets. No EdgeZero tag contains the actions until the first release they produce, which is `v1.1.0` if they merge before it. A downstream project that wants them earlier pins the merge commit's SHA.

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
2. The first implementation PR, "Part of #584": `set-workspace-version` and `version-core`. In the same PR, EdgeZero uses the new script to set `main` to `1.1.0-dev`, switches the changelog headings, cuts the `1.0.0` section and adds `edgezero --version`.
3. The repository settings above, by an org admin.
4. The second implementation PR, "Part of #584": `open-release-pr`, `finish-release`, `tag-prerelease` and `verify-release-tag`, EdgeZero's four workflows, and the downstream guide. It merges after the settings exist and after a trial on a fork.
5. The first release through the process, `v1.1.0`. It is the first tag that contains the actions. #584 closes after it.

`main` must say `1.1.0-dev` before the workflows land. The lower-bound check in `finish-release` still covers a mistake in that order.

## Gotchas

- **Unbumped window.** Between the release PR merging and the `Start <N> development` PR merging, `main` says `V` while it moves past the tag. Merge the bump PR before anything else. A run of `finish-release` on a later commit in that window finds `v<V>` and does nothing. If the tag is still missing, that run fails, as described under recovery.
- **Patch releases carry everything.** A patch release comes from `main`, so it ships every change merged since the last tag, features included, and the changelog cut moves all of `[Unreleased]` under it.
- **Prerelease versions and version requirements.** A requirement like `"1.1"` does not match `1.2.0-dev` or `1.2.0-rc.1` ([Cargo book, pre-releases](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html)). Every internal dependency is a path dependency with no version requirement, so nothing inside the repo changes. Cargo also checks a `version` key written next to `git` against the dependency's manifest. A user who writes `{ git = "...", branch = "main", version = "1.1" }` would therefore get an error on a `1.2.0-dev` `main`. That consequence is inferred from the Cargo book and not tested. Users who pin a tag are unaffected, as Trusted Server does today. The deploy and generator docs should show tag pins without a `version` key.
- **Older irregular tags.** `ts-axum-rc-20261111` has no `v`, and every lookup ignores it. The `v0.0.12-rc-*` tags look like prerelease tags but say `0.1.0`. They stay as they are. No lookup counts prerelease tags, and `verify-release-tag` runs only when a tag is pushed, so it never reads them.
- **`v1.0.0` keeps saying `0.1.0`.** `verify-release-tag` runs only on new tags, so it never reads `v1.0.0`.
- **A tag that is wrong can't be fixed in place.** The update-and-deletion ruleset has no bypass actors. Removing a bad tag takes an admin who disables that ruleset first, and the change appears in the ruleset history.

## Follow-ups

- **Pin the generator.** With the version trustworthy, `edgezero new` can write `tag = "v<CARGO_PKG_VERSION>"` into the git fallback for a release build and `branch = "main"` for a `-dev` build. A generated project would then build against the EdgeZero that scaffolded it.
- **Downstream pin updates.** When EdgeZero releases, something should open a PR that moves Trusted Server's `tag = "v1.0.0"` pins to the new tag.
- **`queue: max`.** Adopt it in the release workflows once the pinned actionlint accepts it.
- **Candidates for Trusted Server.** Trusted Server can adopt `tag-prerelease` once it has a candidate strategy compatible with its branch-containment guard and the 403 behind it. One option is to also push each candidate commit to a branch.
- **Maintenance branches.** If a release line ever needs fixes without the rest of `main`, that needs a per-line lower bound and a next-version rule for a non-default `base-branch`.
- **Publish to crates.io.** The blockers in the `Cargo.toml:21-27` comment are unchanged.

## Verification

- Action tests run with no network, against a path-only fixture workspace and a bare git remote, with `curl` faked. Every clone that claims to be shallow uses a `file://` URL, because git ignores `--depth` for a plain path. The tests are registered in `.github/actions/deploy-core/tests/run.sh`, in the public-surface test and in the environment-scrub test, like the other actions.
- `set-workspace-version 1.1.0-dev` on EdgeZero: `git diff --stat` lists `Cargo.toml` and the six lockfiles, and every `--locked` CI gate passes.
- Workflows, on a fork with its own test App, a `release` environment, a copy of the `main` ruleset with required checks, and both tag rulesets:
  - after the merge, a lightweight tag points at the squash commit on `main`.
  - the release notes match the changelog section.
  - the bump PR opens, and its required checks start without an approval.
  - a cancelled release run, re-run after a later `Cargo.toml` commit, still tags the release commit, and the later commit's run fails naming the version.
  - a candidate run waits for approval. A commit pushed to the branch while it waits is not included. Once approved, the tag points at a commit whose parent is the SHA shown in the resolve job's summary and whose manifest says the candidate version, and the branch is unchanged. A second approved dispatch with the same version on the advanced branch fails and leaves the tag where it was.
  - re-running each workflow after it succeeds changes nothing.
  - a hand-made `v*` tag, and an attempt to move `v1.1.0`, are both rejected.
- `edgezero --version` prints the manifest version (unit test, plus one manual run on the built binary).
- The real `v1.1.0` release, through the process, closes #584.
