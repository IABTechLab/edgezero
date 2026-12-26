# Release Versioning: Release From the Releases Page

## Goal and scope

A maintainer releases EdgeZero from GitHub's Releases page. They draft a release, type the new tag, such as `v1.2.0`, and publish it. A workflow then pushes one commit to `main`. That commit moves `main` to the next development version, `1.2.1-dev`, and moves the changelog entries the release shipped under their own heading. Versions follow Semantic Versioning. The workflow refuses a tag that isn't the next patch, minor or major release, or the next candidate, after the previous tag.

The workspace version in `Cargo.toml` at a tag is not the tag's version. It is the development version that `main` said when the tag was made, so `v1.2.0` says `1.1.1-dev`. The owner chose this on 2026-12-24 over a one-button workflow that would have written the version before tagging (decision 1). Decision 2 lists what it costs.

The same steps must work for projects built on EdgeZero, Trusted Server first. So they ship as composite actions next to the deploy actions, and a downstream project pins them the same way it pins `deploy-fastly`.

In scope:

- Three composite actions under `.github/actions/`. Any Cargo workspace whose members share one version can call them:
  - `set-workspace-version` sets the version everywhere Cargo records it.
  - `finish-release` runs after a tag is created. It checks the tag, then pushes one commit to the base branch. That commit moves the branch to the next development version and, for a release, cuts the changelog.
  - `verify-release-tag` makes the same check of a tag without writing anything, for a tag-triggered job such as a publisher.
- EdgeZero's release workflow, which calls `finish-release`.
- `edgezero --version`.
- A deploy key that may push to `main` past its rules, a `release` environment that only `main` can use, and a tag ruleset.
- Documentation: a versioning page for people who use EdgeZero, and a release guide for maintainers of EdgeZero and of downstream projects, with Trusted Server as the worked example. Updates to the pages that show pins.

Out of scope:

- Publishing to crates.io. The owner does not want it. `publish = false` stays, and the comment at `Cargo.toml:21-27` keeps listing what blocks publishing.
- Writing release notes. They are whatever the maintainer publishes, for example GitHub's generated notes. The changelog stays hand-written prose.
- Releases from maintenance branches. Every release, patch releases included, comes from the base branch.
- Tags for integration branches. Unreleased work is pinned by commit.
- Immutable releases.
- The version of `crates/edgezero-test-harness`. It is a separate workspace that nothing consumes.
- Moving or recreating existing tags.
- Pinning the `edgezero new` git fallback to a tag.
- Trusted Server's adoption. [Its adoption spec][ts-adoption], in IABTechLab/trusted-server#1904, was written for the earlier revision of this design and needs revising. This spec lists only what the actions require of Trusted Server.
- Updating a downstream project's EdgeZero pin when EdgeZero releases.

The last two items are listed under follow-ups.

## Decisions

Each entry gives the answer, then the reason.

1. **Approach: release from the Releases page, and a workflow moves `main` afterwards.** The owner approved an earlier revision of this spec on 2026-12-18. That revision opened a release PR that wrote the version, tagged its merge commit, and opened a second PR to move `main` on. #585 implemented it. On 2026-12-24 the owner found that process too complicated: "i just want to able to use release from GH that will create new tag and do all the steps? .. it seem to complicated" and "why i need to go action when I can just go to release and generate new release". Two options were offered. One was a single workflow button that writes the version, tags it and moves `main`. The other was the Releases page, with the tag as the only version. The owner chose the second: "i want 1 but I want to main to move version up like we discussed". The owner then said "yes" to a release App pushing straight to `main`, later replaced by a deploy key (decision 7). The owner also asked that the actions stay reusable for Trusted Server. This revision replaces the release PRs, the `Start` PR and the rule that tags match the manifest.
2. **The manifest at a tag says the development version before it.** GitHub creates the tag on a commit that already exists. Nothing can change that commit's files first. So:
   - A git dependency at `tag = "v1.2.0"` resolves EdgeZero's packages as version `1.1.1-dev`. A `version = "1.2"` key next to it fails: "if you are looking for the prerelease package it needs to be specified explicitly". Both results come from Cargo 1.100.1, run on 2026-12-24 against a local git repository whose `Cargo.toml` said `1.1.1-dev` at the tag `v1.2.0`.
   - `edgezero --version` on a build of `v1.2.0` prints `edgezero 1.1.1-dev`.
   - A workflow that uses `deploy-fastly@v1.2.0` runs that commit's files, as before. No version string is involved.
   - A project that builds and ships artifacts from a tag, as Trusted Server's publisher does, runs `set-workspace-version` with the tag's version in its build job before it builds. Its artifacts then report the release version.

   Before choosing, the owner was told that the tagged tree keeps the old version. Issue #584 asks for the opposite in its title and its first requirement: "The workspace version at each `vX.Y.Z` tag is `X.Y.Z`". Its text is updated to match once this revision is approved (see Rollout).
3. **Development version: after a tag for `X.Y.Z` or `X.Y.Z-rc.N`, `main` becomes `X.Y.(Z+1)-dev`.** The owner said "version should on dev should 1.4.1-dev if released version 1.4.0", "1.4.2-dev if release version is 1.4.1 and so on" and "i don't want to manual manage next version", and on 2026-12-18 chose "move main to 1.5.1-dev" after a candidate of `1.5.0`. This revision keeps the rule. `X.Y.(Z+1)-dev` sorts above `X.Y.Z` and below every release that can come next. The `-dev` suffix marks a build of `main` as unreleased, the way wasmtime and Bevy use it.
4. **First development version: `1.1.1-dev`.** Decision 3 applied to `v1.1.0`, the newest release on 2026-12-24, gives it. #585 sets it. If a release is made by hand before #585 merges, #585 is realigned to that release's `X.Y.(Z+1)-dev` and gives the release a changelog section first. Otherwise `main` would sit below the tag. `v1.0.0`, `v1.0.1` and `v1.1.0` stay as published, with `0.1.0` in their manifests.
5. **Which tags are accepted.** The maintainer types the tag, so a check runs before anything is written. A tag passes when all of these hold:
   - it is `v` followed by a release or candidate version.
   - its commit is on the base branch.
   - no release or candidate tag sorts above it.
   - it is a version the earlier revision would have computed from the tag before it. That is `semver.inc(previous, patch | minor | major)`, or one of those three with `-rc.N` where `N` is one above the last candidate tag of that version, or 1 when there is none.

   After `v1.1.0` that allows `v1.1.1`, `v1.2.0`, `v2.0.0` and each of them with `-rc.1`. The last rule keeps semver's increment-by-one numbering and catches typos such as `v1.20.0`. The check is my call. It keeps the version rules the owner accepted on 2026-12-11 and 2026-12-18, now applied to a typed tag instead of a computed one.
6. **Candidates: `vX.Y.Z-rc.N`, published from the Releases page as pre-releases.** The owner chose a candidate path on 2026-12-11 and candidates on `main` on 2026-12-17. A candidate moves `main` like a release does and leaves the changelog alone, so its entries stay under `[Unreleased]` until the release. Integration branches get no tags. Unreleased work is pinned by commit, `rev = "<sha>"`. Every new tag starts with `v`. Earlier tags without one, such as `ts-axum-rc-20261111`, are ignored. One maintainer may release alone, as the owner chose on 2026-12-18. Publishing a release needs no approval.
7. **The finish commit goes straight to `main`, pushed with a deploy key.** The owner chose a straight push on 2026-12-24 over opening a `Start <N> development` PR for each release. That revision pushed with a token from a release GitHub App. On 2026-12-25 the owner chose a repository deploy key over the App, after weighing a PR-based finish and a manual version bump. The `main` ruleset gets the bypass actor "Deploy keys", so the key's push skips the PR, review and status-check rules. That bypass admits every deploy key with write access, so the release key stays the repository's only write key (see Gotchas). `finish-release` reads with the job's `github.token` and uses the key only for the push. The private key lives in the `release` environment as the secret `RELEASE_DEPLOY_KEY`, and that environment's deployment-branch policy admits only `main`. A job started by a tag push runs the tagged commit's copy of the workflow. A tag on an unreviewed commit would then run unreviewed code. So the job that holds the key never runs on the tag event. A tag-push job without the key starts the finish job on `main` with `workflow_dispatch`, and the finish job runs `main`'s reviewed copy (see EdgeZero's workflow).
8. **One tag ruleset: nobody but a repository admin may move or delete a `v*` tag.** The Releases page creates the tag as the maintainer who publishes, so the earlier revision's creation ruleset, which only that revision's App could bypass, is dropped. Anyone who can publish a release can create a `v*` tag. Admins may bypass the ruleset so they can delete a mistyped tag (see Gotchas). The earlier revision had no bypass actors. Both changes are my call. Downstream projects run these actions from an EdgeZero tag with their own deploy keys, so a moved tag would run different scripts under the same pin. That is why tags stay permanent for everyone else. Immutable releases stay off, as the owner chose on 2026-12-11. The seven irregular tags the owner chose to delete on 2026-12-18 were already gone from the remote on 2026-12-23.
9. **Changelog: Keep a Changelog headings, with the released text labeled by its tags.** This is unchanged from the approved revision, and #585 has applied it. The headings are `## [Unreleased]` and `## [X.Y.Z] - YYYY-MM-DD`. The text is split into `[1.0.0]`, `[1.0.1]`, `[1.1.0]` and `[Unreleased]` by what each tag shipped. A released section keeps the text its tag shipped. #571's later rewording of two `v1.0.0` bullets is a new entry under `[Unreleased]`. `finish-release` cuts each later release's section after the tag, from `[Unreleased]` as the tagged commit had it.
10. **Tags: lightweight and unsigned.** The Releases page creates lightweight tags, and Trusted Server's publisher requires one. Three things vouch for a tag. Creating it takes write access. The tag ruleset keeps it in place. The check of decision 5 refuses a bad tag before `main` moves.

## Where things stand

| Fact | Evidence |
| --- | --- |
| The workspace version is `0.1.0` at every tag from `v0.0.1` to `v1.1.0` | `[workspace.package] version` in `Cargo.toml` at each tag |
| Ten crates inherit it | `version = { workspace = true }` in each `crates/*/Cargo.toml` except the test harness |
| A maintainer published each release from the GitHub Releases page, targeting `main`, which created a lightweight tag. The newest, `v1.1.0`, is at `bdda74c1` (#634), published on 2026-12-23 | `git cat-file -t v1.1.0` returns `commit`; `gh release list` |
| Six lockfiles record the versions of root-workspace members | root, `examples/app-demo`, `examples/geo-kv-prototype`, `examples/geo-spin-loader`, `crates/edgezero-test-harness/fixtures/reusable-app`, `crates/edgezero-test-harness/fixtures/request-fidelity` |
| CI already rejects a lockfile that disagrees with the manifest | `--locked` gates in `.github/workflows/format.yml` and `.github/workflows/test.yml` |
| `edgezero healthcheck` and `edgezero rollback` already take a required `--version <n>`, the platform service version | `crates/edgezero-cli/src/args.rs` |
| Users pin the deploy actions by ref | `uses: IABTechLab/edgezero/.github/actions/deploy-fastly@<ref>` in `docs/guide/deploy-github-actions.md` and `docs/guide/deploy-action-adoption.md` |
| `main` requires a PR with one approval, squash merges only, linear history and passing checks, and has no bypass actors | `main` ruleset 13333642, read on 2026-12-24: rules `deletion`, `non_fast_forward`, `pull_request` (`allowed_merge_methods: [squash]`, `required_approving_review_count: 1`), `required_linear_history`, `required_status_checks`; `bypass_actors: []` |
| The `main` ruleset is a repository ruleset, so it accepts a deploy-key bypass actor. GitHub added deploy keys as ruleset bypass actors on 2024-04-30 | ruleset 13333642 |
| A deploy-key bypass actor covers every deploy key with write access. It names no single key, and its only bypass mode is `always`. A read-only deploy key can't push at all | REST `actor_type: DeployKey`, `actor_id: null`, `bypass_mode: always` |
| The repository has one deploy key, `EDGEZERO_DEPLOY_KEY`, and it is read-only | the repository's deploy keys |
| The repository's other default-branch ruleset, for Copilot code review, is disabled | the repository's rulesets |
| Nothing protects tags | the repository's rulesets all target branches; immutable releases are off |
| The pinned actionlint rejects `concurrency.queue` | actionlint 1.7.7 reports `unexpected key "queue" for "concurrency" section` |

What #585 already holds at `d9ace8f5`, from the earlier revision:

- Shared code in `deploy-core` and `version-core`, and the four actions `set-workspace-version`, `open-release-pr`, `finish-release` and `verify-release-tag`, each with offline tests.
- The workflows `release-prepare.yml`, `release.yml` and `release-tag-guard.yml`.
- `main` at `1.1.1-dev`, the changelog split, `edgezero --version`, the versioning page and the release guide.

Trusted Server, read on 2026-12-23:

| Fact | Evidence |
| --- | --- |
| Its workspace version is `0.1.0` at its newest tag, `v1.2.0` (lightweight), and on `main` | `[workspace.package] version` in its root `Cargo.toml` |
| It pins eight EdgeZero crates by tag | `edgezero-* = { git = "https://github.com/IABTechLab/edgezero", tag = "v1.1.0" }` in its root `Cargo.toml` |
| Its `release.yml` runs on pushes to `main` and on `v*` tags, and its `checks` job refuses a tag whose commit is on no remote branch | `release.yml`; `release-build.yml` |
| Publication is switched off, and a maintainer created each of its releases by hand. Its publisher requires a lightweight tag at the source commit, accepts prerelease tags, and refuses to run if a release or draft for the tag exists | `vars.RELEASE_PUBLICATION_ENABLED` is unset; `scripts/release/publish.mjs` |
| Its `main` ruleset has three bypass actors: org admins, a repository role and one user. Its rulesets target branches only | ruleset 4270201 |
| Its browser script hard-codes its version | `const VERSION = '0.1.0';` in `crates/trusted-server-js/lib/src/core/index.ts` |
| A test requires every `uses:` line in its release workflows to match `actions/<name>@v<N>` | `scripts/release/phase1.test.mjs` |
| Its changelog uses Keep a Changelog headings, and what `v1.2.0` shipped is still under `[Unreleased]` | `CHANGELOG.md` at `main` |

Trusted Server has no deploy keys. Its `main` ruleset 4270201 is a repository ruleset, so it accepts a deploy-key bypass actor. Both were read later than the table above, for the deploy key.

## How other projects compare

Each project surveyed on 2026-12-10 commits the version to `Cargo.toml` and tags that commit: hashbrown and uv after a release PR merges, ripgrep from a maintainer's machine, wasmtime and Bevy on a release branch. This design does not. The tag comes first, and the version follows on `main` (decision 2). It keeps wasmtime's and Bevy's `-dev` version on `main`, and it makes the bump in the same run as the release, so the bump can't fall behind the way Bevy's did. The revision of this spec at `d9ace8f5` has the full survey and why the version can't be set from the tag at build time.

## Design

### Version lifecycle

```text
main 1.4.1-dev ─ PRs ─ "Finish v1.5.0-rc.1" ─ 1.5.1-dev ─ PRs ─ "Finish v1.5.0" ─ 1.5.1-dev ─ PRs ─ "Finish v1.5.1" ─ 1.5.2-dev
      │                                         │                                  │
tag v1.5.0-rc.1                            tag v1.5.0                         tag v1.5.1
```

Each tag goes on a commit that is already on `main`, chosen on the Releases page. The `Finish` commit lands right after it. `Finish v1.5.0` only cuts the changelog, because `main` already says `1.5.1-dev` after the candidate.

### Versions and tags

- A **release version** is `X.Y.Z`, each part a number without leading zeros.
- A **development version** is `X.Y.Z-dev`. Only branches carry one. No tag does.
- A **candidate version** is `X.Y.Z-rc.N`, where `N` is a number from 1 up without leading zeros. `1.5.0-rc.1` and `1.5.0-rc.12` are candidate versions. `1.5.0-rc`, `1.5.0-rc.0`, `1.5.0-rc.01`, `1.5.0-rc-axum.1` and `1.5.0-beta.1` are not.
- A **release tag** is `v` followed by a release version. A **candidate tag** is `v` followed by a candidate version.
- Cargo and semver order them the same way: `1.4.0` < `1.4.1-dev` < `1.4.1` < `1.5.0-rc.1` < `1.5.0-rc.2` < `1.5.0-rc.10` < `1.5.0`, as checked with `semver.compare` from npm's `semver` 7.8.5.
- **The newest tag** is the greatest remote release or candidate tag in that order. Tags that match neither pattern never count.
- **The next versions** after a tag `T` are `semver.inc(T, choice)` for each choice:
  - when `T` is a release `X.Y.Z`: `patch` gives `X.Y.(Z+1)`, `minor` gives `X.(Y+1).0`, and `major` gives `(X+1).0.0`.
  - when `T` is a candidate `X.Y.Z-rc.N`: `patch` gives `X.Y.Z`. `minor` gives `X.Y.0` when `Z` is 0 and `X.(Y+1).0` otherwise. `major` gives `X.0.0` when `Y` and `Z` are both 0 and `(X+1).0.0` otherwise.

  After `v1.4.0` they are `1.4.1`, `1.5.0` and `2.0.0`. After `v1.5.0-rc.1`, `patch` and `minor` both give `1.5.0`, and `major` gives `2.0.0`. Those values were checked with `semver.inc` from npm's `semver` 7.8.5. Each also has a candidate, with `-rc.N` added, where `N` is one higher than the greatest `N` among the remote tags `v<X.Y.Z>-rc.<N>`, or 1 when there is none.
- After a tag for `X.Y.Z` or `X.Y.Z-rc.N`, the next development version is `X.Y.(Z+1)-dev`.

### The actions

The actions live next to the deploy actions, so a downstream project pins them the same way, for example `IABTechLab/edgezero/.github/actions/finish-release@<sha or tag>`. Each action keeps its scripts in its own `scripts/` directory. Version code they share lives in `.github/actions/version-core/scripts/`, the way the deploy actions share `deploy-core`. That library sources `deploy-core/scripts/common.sh` itself, and both are found relative to the script's own path, so the scripts also run from a plain checkout.

The actions reuse what `deploy-core` already has instead of copying it:

- its annotation, input and output helpers, and the `warning` helper #585 adds next to `notice`.
- `github_api`, the REST helper #585 moved out of `require-github-environment`, and `github_error_text`.

Their environment variables use the `EDGEZERO__VERSION__` prefix, because `EDGEZERO__RELEASE__` already belongs to the application-release actions.

| Action | Inputs | What it does |
| --- | --- | --- |
| `set-workspace-version` | `version` | Checks everything first, then writes the version and refreshes the lockfiles. Output: `version` |
| `finish-release` | `tag` (required), `deploy-key` (required), `github-token` (default `${{ github.token }}`), `base-branch` (default `main`), `changelog` (default `CHANGELOG.md`, empty to skip), `release-date` (default today, UTC), `git-user-name`, `git-user-email` | Checks the tag, then pushes one commit to the base branch with the next development version and, for a release, the changelog section. Outputs: `version`, `tag`, `next-version`, `commit` |
| `verify-release-tag` | `tag` (default `${{ github.ref_name }}`), `github-token` (default `${{ github.token }}`), `base-branch` (default `main`) | Checks the tag the same way and writes nothing. Output: `version` |

A maintainer can also run `.github/actions/set-workspace-version/scripts/set-workspace-version.sh <version>` from a checkout.

`finish-release` runs that script as a child process, with the token, the deploy key and the five GitHub file-command variables removed from its environment: `GITHUB_ENV`, `GITHUB_OUTPUT`, `GITHUB_PATH`, `GITHUB_STATE` and `GITHUB_STEP_SUMMARY`. Otherwise its own `version` output would land in the caller's output file and overwrite `finish-release`'s.

#585 removes `open-release-pr`, the pull-request and body-cap helpers in `version-core`, their tests and fakes, and the workflows `release-prepare.yml` and `release-tag-guard.yml`.

### What a calling repository needs

The actions work in any repository that meets these conditions:

- Every member of the root workspace inherits `version = { workspace = true }` from one `[workspace.package] version`. The actions fail and name every member that reports a different version.
- Every other string that reports the product's version comes from the workspace version at build time. A project that ships built artifacts sets the tag's version with `set-workspace-version` in its build job (decision 2). In EdgeZero, `edgezero --version` is the only such reader, and it reads `CARGO_PKG_VERSION`.
- Every release and candidate tag is a lightweight tag that starts with `v`, on a commit on the base branch.
- The base branch says a development version before the first tag the actions see.
- The changelog uses Keep a Changelog headings and has a `## [Unreleased]` heading, or the caller passes `changelog: ''`. Link reference definitions are optional. When an `[Unreleased]:` definition exists, it must have the form `<base>/compare/<ref>...HEAD`.
- The job provides `git` and `jq`. `finish-release` and `verify-release-tag` also need `curl` and `base64`. `finish-release` and `set-workspace-version` also need `cargo` and `realpath`, and `finish-release` also needs `ssh`. The calling job sets up `cargo` the same way its other jobs do. The actions install nothing.
- The token and the deploy key are passed to the action as inputs, never put into a `run:` script. The checkout uses `persist-credentials: false`. The actions fail if any `http.*.extraheader` is already configured.
- `finish-release` and `verify-release-tag` only read with their token, so `github.token` works with `contents: read`. `finish-release` pushes with its `deploy-key`, the private key of a deploy key with write access. The base branch's ruleset has the bypass actor "Deploy keys", so that push gets past its rules.
- `finish-release` runs in a job whose ref is the base branch. It checks `GITHUB_REF`. A tag-push job without the key starts that job with `workflow_dispatch` (decision 7). The finish job runs in a concurrency group with `cancel-in-progress: false`.
- `base-branch` is the branch every release and candidate comes from. Maintenance branches are not supported.

### Remote access and credentials

The actions never read local tags. A default `actions/checkout` is shallow and fetches no tags, so a check against local tags would pass without checking anything. The actions list tags with `git ls-remote --tags origin`. To read a file at a tag or branch, they fetch that one ref with `--depth 1` and read the file from it. Whether a tag's commit is on the base branch comes from the REST compare endpoint, `GET compare/<tag commit>...<base tip>`. Its `status` is `ahead` or `identical` exactly when the tag's commit is an ancestor of the tip. So no checkout needs history.

Every `ls-remote` and `fetch` authenticates with the token the action receives, because a private repository refuses even reads without it:

- The token travels as `AUTHORIZATION: basic <base64 of x-access-token:<token>>`, set as `http.<server-url>/.extraheader` through the `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0` and `GIT_CONFIG_VALUE_0` environment variables of that one git command. It never appears in a command's arguments or in `.git/config`. The `<server-url>` scope comes from `GITHUB_SERVER_URL`, so git sends the header to no other host.
- Before the first git command, each action registers both the token and the encoded header value with `::add-mask::`.
- Each action fails before its first remote command if `git config --get-regexp '^http\..*extraheader$'` finds a header. A leftover header from a checkout without `persist-credentials: false` would otherwise send two `Authorization` headers.
- REST calls go through `github_api`, which passes the token to `curl` on standard input.

Only `finish-release`'s push uses the deploy key. It goes over SSH:

- The `deploy-key` input reaches the script as `EDGEZERO__GITHUB__DEPLOY_KEY`. The script stops exporting it on its first line after `set -euo pipefail`, before it starts any command, then reads it once and unsets it, so no process the action starts sees the key. The value must be non-empty and contain a line matching `-----BEGIN .*PRIVATE KEY-----`. Otherwise the action fails with "deploy-key must be a private key" and never prints the value.
- Before any git command, the action registers each non-empty line of the key with `::add-mask::`.
- It writes the key to a `mktemp` file under `RUNNER_TEMP`, or `TMPDIR`, or `/tmp`, with mode 600. It strips any CR characters and ends the file with exactly one newline, because OpenSSH rejects a key without one. Before it creates the file, it fails unless that directory is an absolute path of letters, digits, `.`, `_`, `-` and `/`, because ssh expands `%`, `~` and whitespace in the paths it is given. It also fails when the directory, resolved with `realpath`, is inside the current directory, which the clean-root check then requires to be the checkout's root, or inside `GITHUB_WORKSPACE` when that is set, which also covers a run started below the checkout's root. That check runs no git, because no git command may run before the masks. So the key is never in the workspace.
- It builds known_hosts in a second `mktemp` file, one `<host> <key>` line for each entry of `.ssh_keys[]` in the API's `GET /meta`. It reads `/meta` after the tag check and before the first push, so a run from another ref, or with a tag that fails the tag's form check, makes no remote access. It fails before any push when that request fails or lists no keys, or lists anything but one-line strings. It never uses `ssh-keyscan` or `StrictHostKeyChecking=accept-new`. The request goes through `github_api`, which requests a path that starts with `/` as `<api url><path>`, not under `repos/<repository>/`.
- The push URL is `git@<host>:<owner>/<repo>.git`. `<host>` is the host of `GITHUB_SERVER_URL`, `https://github.com` by default, which must be `https://` followed by a hostname. `<owner>/<repo>` is `EDGEZERO__GITHUB__REPOSITORY`. The reads use `origin`, and the push uses this URL, so both must name the same repository. The push runs `git` without the token's header. A push that fails for any reason other than a moved branch prints git's output and names that URL.
- The push alone gets `GIT_SSH_COMMAND` and `GIT_SSH_VARIANT=ssh`, in the environment of that one git command. Neither is exported to the script or written to `.git/config`. The command is `ssh -F /dev/null -i <key file> -o IdentitiesOnly=yes -o IdentityAgent=none -o BatchMode=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=<known_hosts file> -o GlobalKnownHostsFile=/dev/null -o ConnectTimeout=30`, with both paths quoted by `printf %q` for the shell that git runs it in. `GlobalKnownHostsFile=/dev/null` keeps ssh from also trusting the runner's `/etc/ssh/ssh_known_hosts`, so the keys from `GET /meta` are the only host keys it accepts. `ConnectTimeout=30` ends a connection attempt that hangs, instead of holding the job until its timeout.
- An EXIT trap removes both files with deploy-core's `cleanup_sensitive_temps`, which fails a clean run if the removal fails. It runs on every exit the shell handles. A SIGKILL, such as the one that ends a cancelled job after its grace period, leaves them in `RUNNER_TEMP`.

### `set-workspace-version`

This is the only code that writes the version. It checks everything before it writes anything, so a failed run leaves the tree unchanged.

1. **Validate.** It rejects anything that is not a release, development or candidate version.
2. **Preflight.** It reads the current workspace version `W`, then:
   - it fails unless every member from `cargo metadata --no-deps` inherits its version, with `version.workspace = true` or `version = { workspace = true }`. It names each member that doesn't.
   - it fails unless every member reports `W`, naming each one that doesn't.
3. **Write.** It rewrites the `version` line under `[workspace.package]` in the root `Cargo.toml`, tracking section headers line by line, indented ones included, as TOML allows. The line may have any spacing and a comment, and sets a one-line string in double or single quotes. The write changes only the version inside the quotes. Other strings Cargo accepts, such as a multi-line string or one with an escape, count as no version, so the actions never misread one. It writes through a temporary file and `mv`, because `sed -i` takes different arguments on GNU and BSD. It fails if the section or the line is missing.
4. **Check members.** Every member must now report the new version.
5. **Refresh lockfiles.** It considers every tracked `Cargo.lock` with a path entry for a member. If the lockfile's directory is a workspace root, it runs `cargo metadata --format-version 1` there, without `--offline`. A lockfile elsewhere gets a warning that names it and is skipped, because Cargo never reads it.

If step 5 fails, for example on a network error, steps 3 and 4 have already written the new version. A re-run passes the preflight and finishes step 5.

It leaves the changelog alone. The earlier revision cut the changelog here for a release version. Now only `finish-release` cuts it, after the tag. The approved revision's trials of steps 3 to 5 on EdgeZero and on Trusted Server still hold. It must not touch the other files in EdgeZero that say `0.1.0`: templates, fixtures and examples carry their own versions.

### The tag check

`finish-release` and `verify-release-tag` share one check in `version-core`. It takes the tag and the base branch, and fails with a message that names the tag and what is wrong:

1. **Form.** The tag is `v` followed by a release or candidate version.
2. **On the base branch.** The tag exists on the remote as a lightweight tag, and its commit is an ancestor of the base branch's tip. For an annotated tag the remote names a tag object, not a commit, so the check refuses it and says that release and candidate tags must be lightweight. A failed compare request is reported as an API error, not as a tag off the branch.
3. **Newest.** No remote release or candidate tag sorts above it.
4. **Follows the previous tag.** With `P` the newest remote release or candidate tag other than this one, the tag's version is one of the next versions after `P`, or a candidate of one of them with the next `N` (see Versions and tags). When there is no `P`, any tag that passes steps 1 to 3 passes.

A tag that fails step 4 has no place in the sequence. Its message says that a repository admin can delete the tag and its release, and that the next release needs the right tag. A tag that fails step 3 may be right, when the next tag was published before its finish run reached the check. Its message says to keep it in that case and, for a release, to move the entries it shipped under its own heading in a PR. Otherwise one of the two tags is wrong, and a repository admin can delete it and its release.

### `finish-release`

1. **Check the trigger.** `GITHUB_REF` must be `refs/heads/<base-branch>`, and the checked-out `HEAD` must equal `GITHUB_SHA`. So the action runs only from the base branch's own copy of the workflow. Otherwise the run fails before it touches the remote.
2. **Check the tag**, as above. Call its version `V`.
3. **Read the base branch.** It reads the tip's SHA and its workspace version `B` from the remote. `B` must be a development version. The next development version `N` is `X.Y.(Z+1)-dev`, from the `X.Y.Z` part of `V`.
4. **Version.** When `N`'s `X.Y.Z` is greater than `B`'s, it runs `set-workspace-version N` on the tip. Otherwise the version stays, for example after a candidate, which moved `main` to `N` already.
5. **Changelog.** This step applies only to a release version, and only when `changelog` is not empty. If the tip's changelog already has `## [V]`, there is nothing to do. Otherwise it compares the `[Unreleased]` section at the tag with the one at the tip:
   - **Equal:** it adds `## [V] - <release-date>` below `## [Unreleased]`. The entries move into the new section, and `## [Unreleased]` is left empty. When the file has an `[Unreleased]: <base>/compare/<prev>...HEAD` definition, the cut rewrites it to `<base>/compare/vV...HEAD` and adds `[V]: <base>/compare/<prev>...vV` below it.
   - **Different:** a PR changed `[Unreleased]` after the tag was made. Some of its entries are then not in the release, and the action can't tell which. It makes no cut and records the problem for step 7.
6. **Commit and push.** If steps 4 and 5 changed anything, it commits on the tip as `Finish v<V>`, as `git-user-name` and `git-user-email`, and pushes the commit to `refs/heads/<base-branch>` as a plain fast-forward, over SSH with the deploy key. It never passes `--force` or `--force-with-lease`, because the deploy key may bypass the rule that blocks non-fast-forward pushes. If the push is rejected because the branch moved, it goes back to step 3, at most three times.
7. **Report.** It writes its outputs. `commit` is the SHA of the `Finish` commit this run pushed, and is empty when the run pushed nothing. If step 5 found a difference, the run then fails with a message. The message says to move the entries the tag shipped under `## [V] - <release-date>` in an ordinary PR. After that PR merges, a re-run passes. The version push of step 6 has already landed.

A re-run after success finds the version set and the heading present, and pushes nothing.

`release-date` defaults to the run's UTC date. EdgeZero's workflow passes the UTC date of the tag push. It reads that date from when GitHub created the tag-push run, seconds after the push, so a start job that waits past midnight UTC, or is re-run, passes the same date. A re-run of the finish run keeps it, and so does a run started by hand with the same inputs.

### `verify-release-tag`

A tag-triggered job runs it right after `actions/checkout` with `persist-credentials: false`, because the check reads tags from `origin`. It reads no `Cargo.toml`. It runs the tag check and fails when the tag doesn't pass. It cannot undo a bad tag, but it stops a release built from one. A project that publishes from tags uses it so that a mistyped or off-branch tag builds nothing. EdgeZero publishes nothing from tags, and its finish run already makes the check, so EdgeZero's own workflow doesn't call it.

### EdgeZero's workflow

EdgeZero calls `finish-release` by local path (`./.github/actions/finish-release`), so a change to an action runs in EdgeZero's own release before any downstream project pins it.

`.github/workflows/release.yml` has two triggers and two jobs:

- **`start`** runs on pushed `v*` tags, the push the Releases page makes when it creates the tag. It has `permissions: actions: write` and no secrets. It reads its own run's `created_at` with `gh api repos/<owner>/<repo>/actions/runs/<run id>`, and fails without dispatching if that isn't a timestamp. It then runs `gh workflow run release.yml --ref main` with the tag and the UTC date of `created_at` as inputs, using `GITHUB_TOKEN`. GitHub starts runs for `workflow_dispatch` events caused by `GITHUB_TOKEN`. The tag name reaches the command through an environment variable, never inside `run:`. It has `timeout-minutes: 5`.
- **`finish`** runs on `workflow_dispatch` with the inputs `tag` (required) and `release-date` (optional), only when `github.ref` is `refs/heads/main`. It declares `environment: release` and runs in concurrency group `release` with `cancel-in-progress: false`. It has `permissions: contents: read`. It installs Rust from `.tool-versions` the way `test.yml` does, then calls `finish-release` with `deploy-key: ${{ secrets.RELEASE_DEPLOY_KEY }}` and no `github-token`, so the default `github.token` does the reads. Actions in this job are pinned to full commit SHAs. It has `timeout-minutes: 15`, because `github_api` sets no curl timeout and a hung call would otherwise hold the `release` group for GitHub's default of six hours.

A maintainer recovers a failed finish run by re-running it, or by running Release from the Actions tab with the tag.

### Repository settings

An org or repository admin sets these up once, before #585 merges:

- **The deploy key.** Generate a key pair with no passphrase, with `ssh-keygen -t ed25519 -N "" -C "IABTechLab/edgezero release" -f release-deploy-key`. In the repository's Settings, under Deploy keys, add `release-deploy-key.pub` with the title `Release` and "Allow write access".
- **The `release` environment.** Its deployment-branch policy admits only `main`. It holds the secret `RELEASE_DEPLOY_KEY`, the contents of `release-deploy-key`. Both local key files are then deleted. The key is stored only as a secret of the `release` environment, never as a repository or organization secret named `RELEASE_DEPLOY_KEY`. A job on any branch could read one of those, without the environment's branch policy, and `secrets.RELEASE_DEPLOY_KEY` falls back to it when the environment lacks the secret. The environment must exist before the workflow runs. When a job names an environment that doesn't exist, GitHub creates it with no branch policy and no key, so `finish-release` fails on the empty `deploy-key` before any write.
- **The `main` ruleset.** Add the bypass actor "Deploy keys", with bypass mode "always", the only mode GitHub offers for deploy keys. Its rules don't change. The bypass admits every deploy key with write access, so the release key stays the repository's only write key. Read-only keys can't push at all, and the existing `EDGEZERO_DEPLOY_KEY` is read-only.
- **Tag ruleset "Release tags are permanent".** Target `tag`, include `refs/tags/v*`, rules `update` and `deletion`, with the role "Repository admin" as its only bypass actor. The deploy key doesn't change it. The release key can create a `v*` tag but can't move or delete one.
- **Rotation.** Generate a new key pair, add the new public key, replace the secret in the `release` environment, then delete the old deploy key and both new local key files.

### Trusted Server as a downstream user

Trusted Server can adopt all three actions, candidates included. [Its adoption spec][ts-adoption] made its choices for the earlier revision and needs revising. What follows is what the actions require of Trusted Server. It is based on reading Trusted Server's repository. Only the version-bump trial was run against it.

1. **`## [Unreleased]`, holding only unreleased entries.** What `v1.2.0` shipped is still under it. The first release through `finish-release` would move those entries into the new release's section, unless they first move under their own `[1.2.0]` heading.
2. **A development version on `main`, `1.2.1-dev`,** from its newest tag `v1.2.0`, set once with `set-workspace-version` in an ordinary PR.
3. **Its own deploy key with write access, the bypass actor "Deploy keys" on its `main` ruleset, and its own `release` environment.** It has no deploy keys today, so the release key would be its only one. Its ruleset already has three other bypass actors. They don't affect the actions. `finish-release` acts only on tags.
4. **Its finish workflow,** in the shape of EdgeZero's: a `start` job on its `v*` tags and a `finish` job on its `main`.
5. **Its tags and releases.** While its publication is off, its maintainers can release from the Releases page as EdgeZero's do. Once publication is on, its publisher creates the GitHub release with the signed binaries and refuses to run when a release or draft already exists. So its maintainers then push only the tag. Its adoption spec decides how.
6. **Its build sets the tag's version.** Its tag-triggered build runs `set-workspace-version` with the tag's version before building, so the binaries and the browser script report the release (decision 2). Its browser script then takes its version from the workspace version at build time.
7. **`verify-release-tag` in its `checks` job,** limited to `v` tags with an `if` such as `startsWith(github.ref, 'refs/tags/v')`. The job needs `contents: read`. Its own refusal of tags on commits outside every branch stays.
8. **Its pin test** must accept the EdgeZero action pins, or every release build fails.
9. **Its own tag ruleset,** the same as EdgeZero's.

### Versioning the actions

The actions ship inside EdgeZero's tags. Changes to their inputs or behavior go in EdgeZero's changelog under the same semver rules as the crates. A downstream project pins them by full commit SHA, which `check-action-pins.sh` accepts, or by tag. A SHA is the recommendation, because `finish-release` receives a deploy key that can push past the base branch's rules, and a SHA doesn't depend on the tag ruleset. No EdgeZero tag contains the actions until the first release after #585 merges. A downstream project that wants them earlier pins the merge commit's SHA. A project that also depends on EdgeZero's crates pins the actions to the full SHA of the tag its crates use, and moves both pins in one PR.

### Token

GitHub's [workflow trigger docs](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow) say that events caused by `GITHUB_TOKEN` "will not create a new workflow run", with two exceptions. `workflow_dispatch` and `repository_dispatch` events always start runs. A pull request that `GITHUB_TOKEN` opens, reopens or updates starts runs that wait until someone with write access approves them. A push with `GITHUB_TOKEN` starts none. So:

- the tag the Releases page creates is pushed as the maintainer, so it starts `release.yml`'s `start` job.
- `start` dispatches `finish` with `GITHUB_TOKEN`, which is one of the exceptions.
- `finish` pushes with the deploy key, not with `GITHUB_TOKEN`. A push made with a deploy key starts `on: push` workflows, so the `Finish` commit starts `main`'s CI like any other push. That is why the push uses a deploy key.

### Lockfile drift

Lockfile drift needs no new check. The existing `--locked` gates already fail a PR whose lockfiles disagree with the workspace version.

### `edgezero --version`

`version` is in the `#[command(name = "edgezero", ...)]` attribute above `pub struct Args` in `crates/edgezero-cli/src/args.rs`, so clap prints `CARGO_PKG_VERSION`. Without `propagate_version`, only the top-level command gets the flag. `healthcheck` and `rollback` keep their own required `--version <n>`, and a test checks that `edgezero healthcheck` still parses it. A build of `main` prints the development version. A build of a tag prints the development version that `main` said when the tag was made (decision 2).

### Documentation

- **`docs/guide/versioning.md`, for people who use EdgeZero.** It states the policy:
  - EdgeZero follows Semantic Versioning 2.0.0. Its public API, which semver covers, is the public Rust API of the workspace crates other than `edgezero-test-harness`, the `edgezero.toml` manifest format, the `edgezero` CLI's commands and flags, and the inputs and outputs of the composite actions under `.github/actions/`. A breaking change to any of them means a major release. The owner accepted this list on 2026-12-18. Raising the minimum Rust version, or a platform tool's minimum version, is at least `minor` and gets a changelog entry. The toolchain in `.tool-versions` is the tested one.
  - What each kind of version means, and their order.
  - That the manifest at a tag says the development version before it, with the two consequences for a git dependency of decision 2.
  - How to pin: a release tag without a `version` key for normal use, a candidate tag to try a release early, and `rev = "<sha>"` for unreleased work. Actions are pinned by full SHA with the tag in a comment.
  - Which releases get fixes: only the newest, as the owner chose on 2026-12-18.
  - Where to read what a version holds: the changelog and the GitHub releases. `edgezero --version` tells a build of `main` from another build, not which tag it came from.
  - What vouches for a tag (decision 10).
  - That `v1.1.0` and older tags say `0.1.0`, `v1.0.1` is a patch tag that shipped breaking changes, and `v1.1.0` is a minor tag that shipped one.
- **`docs/guide/release-actions.md`, for maintainers of EdgeZero and of projects that adopt the actions.**
  - How to cut a release. Get the changelog wording right in ordinary PRs. Choose `patch`, `minor` or `major` from what `[Unreleased]` lists: only fixes, any addition, any breaking change. Then publish from the Releases page with the next tag, targeting `main`, and check that the Release run moved `main`.
  - How to cut a candidate: the same, with `-rc.N` and "Set as a pre-release".
  - Publishing one release at a time, and waiting for its finish run.
  - How to recover a failed finish run, what to do when `[Unreleased]` changed after the tag, and how an admin removes a wrong tag.
  - What a calling repository needs, the deploy key, environment and ruleset setup with the key's rotation, and one workflow example per action, pinned by full SHA with the tag in a comment.
  - Trusted Server as the worked example of those requirements.
  - That no tag before the first release after #585 merges contains the actions.
- **Edits.** `docs/guide/cli-reference.md` documents `edgezero --version`. The getting-started and CLI reference install examples use `--tag vX.Y.Z` and `tag = "vX.Y.Z"` and link to the versioning page. The two deploy guides say once that `<ref>` is the full SHA of a release tag. `docs/.vitepress/config.mts` lists both pages. `CHANGELOG.md` has an `[Unreleased]` entry for the actions, `edgezero --version` and the versioning page.

`npm run lint`, `npm run format` and `npm run build` in `docs/` must pass.

### Rollout

1. This revision of the spec, approved by the owner. Issue #584's title and requirements are then updated to match decisions 1, 2 and 5.
2. #585, "Part of #584", carries the spec, the plan and the implementation. It keeps what still applies from the earlier revision: `set-workspace-version` without the changelog, `version-core`, the `deploy-core` changes, `main` at `1.1.1-dev`, the changelog split and `edgezero --version`. It reworks `finish-release` and `verify-release-tag`, replaces `release.yml`, removes `open-release-pr`, `release-prepare.yml` and `release-tag-guard.yml`, and rewrites the release guide and the versioning page.
3. The repository settings above, by an org or repository admin. #585 merges after they exist and after a trial on a fork.
4. The first release from the Releases page. The actions and `edgezero --version` alone make it at least `minor`, so `v1.2.0`, unless a breaking entry makes it `v2.0.0`. Its finish run moves `main` to that version's next development version, `1.2.1-dev` after `v1.2.0` or `2.0.1-dev` after `v2.0.0`, and cuts the release's section. #584 closes after it.

#585's own merge pushes no tag, so nothing runs `finish-release` until the first release.

## Gotchas

- **The tagged tree says the version before it.** See decision 2. Read the tags and the changelog, not `Cargo.toml`, to see what a tag is.
- **Prerelease versions and version requirements.** A requirement like `"1.2"` doesn't match `1.1.1-dev` or `1.2.0-rc.1`. Cargo also checks a `version` key written next to `git` against the dependency's manifest, so `{ git = "...", tag = "v1.2.0", version = "1.2" }` fails to resolve (decision 2). Every internal dependency is a path dependency with no version requirement. The documentation shows pins without a `version` key.
- **One release at a time.** A finish run reaches the tag check only after the checkout and the Rust setup, about a minute in. If the next tag exists by then, the earlier run fails step 3 of the tag check, because a newer tag sorts above it. Its `Finish` commit never lands. Later, the next release's `Finish` commit cuts both releases' `[Unreleased]` entries under the next release's heading. The concurrency group doesn't cause this. With `cancel-in-progress: false`, two finish runs never cancel each other: one runs and one waits. Separately, a third run that arrives while one runs and one waits cancels the waiting one, with the same result. Re-running the earlier run doesn't help, because its tag still fails step 3. The earlier tag and its release are right, so nobody deletes them, and the step 3 message says to keep a tag that a newer tag followed on purpose. The release guide says to publish one release at a time and to wait for its Release run to finish. The recovery is a PR that moves the earlier release's entries under its own heading.
- **`[Unreleased]` changed after the tag.** Step 5 of `finish-release` then makes no cut, and the run fails after the version push. The fix is a PR that moves the tag's entries by hand.
- **A wrong tag stays until an admin deletes it.** A tag that fails the check moves nothing. While it is the newest tag, though, every tag that sorts below it fails step 3, and a tag above it passes only if it is one of the next versions after the wrong tag. The fix is that an admin deletes the wrong tag and its GitHub release, which the ruleset allows only them, and the maintainer publishes the right tag.
- **Choosing the size is a person's job.** `patch` is right only when `[Unreleased]` lists fixes alone. A patch release comes from `main`, so it ships everything merged since the last tag. The check confirms that a tag is one of the next versions, not that it is the right one (see Follow-ups).
- **After a candidate, `main` sorts above the coming release.** After `v1.5.0-rc.1`, `main` says `1.5.1-dev`, which semver orders above `1.5.0`. The release of `1.5.0` then changes only the changelog.
- **`v1.0.0`, `v1.0.1` and `v1.1.0` keep saying `0.1.0`.** No check reads them except as the previous tag in step 4 of the tag check.
- **The deploy-key bypass covers every write deploy key.** GitHub's bypass actor "Deploy keys" names no single key. In the REST API it is `actor_type: DeployKey` with `actor_id: null`, and its only bypass mode is `always`. So every deploy key with write access may push to `main` past its rules, and a write key added later for another purpose would get the same reach. The release key must stay the repository's only write key. Read-only keys, such as `EDGEZERO_DEPLOY_KEY`, can't push at all.
- **The key doesn't expire.** The App's private key didn't either, but the App handed `finish-release` a one-hour token, while the deploy key itself reaches the push. A leaked key can push to `main` past its rules until an admin deletes it. Rotation is under Repository settings.

## Follow-ups

- **Pin the generator.** `edgezero new` could write the newest release tag into its git fallback.
- **Downstream pin updates.** When EdgeZero releases, something should open one PR per downstream project that moves its crate tags and its action SHAs to the new tag together.
- **Trusted Server adoption.** Its adoption spec needs revising for this design, in Trusted Server's repository.
- **Check the release size.** `cargo-semver-checks` against the newest release tag could warn when a tag's size doesn't fit the public Rust API change.
- **`queue: max`.** It would keep every waiting finish run, so a third run would no longer cancel the waiting one. It doesn't help when the next tag exists before the earlier run's tag check. The pinned actionlint 1.7.7 rejects the key, so adopt it once actionlint accepts it.
- **Maintenance branches.** A release line that needs fixes without the rest of `main` needs a different tag check and next-version rule.
- **Publish to crates.io.** The blockers in the `Cargo.toml:21-27` comment are unchanged.

## Verification

- Action tests run with no network, against a path-only fixture workspace and a bare git remote, with `curl` faked and a logging `ssh` that pushes to the bare remote. They reuse the shared assertion helpers, fixtures and fake `curl` that #585 added. They are registered in `.github/actions/deploy-core/tests/run.sh`, in the public-surface test and in the environment-scrub test, like the other actions.
- The tag check is tested for each rule: a malformed tag, an annotated tag, a tag off the base branch, a failed compare request, a tag below the newest, a skipped version such as `v1.3.0` after `v1.1.0`, a skipped candidate number, the first tag of a repository, and each accepted next version.
- `finish-release` is tested for a release, a candidate, the release after a candidate, a re-run, a base branch that moved before the push, a base branch whose `[Unreleased]` changed before the first push, a changed `[Unreleased]`, a trigger from another ref, and a malformed tag, which fails with no remote access. A test checks that no push it makes carries a force flag.
- `github_api` requests a path that starts with `/` from the API root, which a deploy-core test checks.
- The workspace version is read and written in each spelling Cargo accepts and the actions support: `version="X"`, `version = 'X'`, and an indented line with tabs and a comment, also under an indented `[workspace.package]` header. Cargo reads the fixture before and after the write. A version in the table after an indented header isn't taken for the workspace's. A multi-line string and a string with an escape, which Cargo also accepts, count as no version and leave `Cargo.toml` unchanged.
- `release.yml`'s start step is run with a `gh` whose run lookup answers a time just before midnight UTC and a `date` that says the next day. It dispatches the earlier date. A run without a creation time fails and dispatches nothing. The guide's copy of the start job matches the workflow's.
- The deploy key is tested. An empty value and one without a private-key line fail with "deploy-key must be a private key" and aren't printed. A key with CRs and no final newline is written without CRs, with one final newline and mode 600, and each non-empty line is masked. No `git`, `ssh` or `curl` the action starts has `EDGEZERO__GITHUB__DEPLOY_KEY` in its environment. `GET /meta` gives one known_hosts line per SSH key, and a failed request, an empty list or a multi-line entry fails. So does a `GITHUB_SERVER_URL` that isn't `https://` followed by a hostname. A temporary directory with a space, `%` or `~`, a relative one, and one inside the checkout each fail with no remote access. The push goes to the SSH URL with both files in its `GIT_SSH_COMMAND`, and neither SSH variable is left in the script's environment or `.git/config`. A failed push names the SSH URL. No key or known_hosts file is left after a run that passed or failed.
- Workflows, on a fork with its own deploy key with write access, a `release` environment holding it, a copy of the `main` ruleset's rules with the bypass actor "Deploy keys", and the tag ruleset:
  - publishing a release with no candidate before it, from the Releases page, starts `start`, which starts `finish` on `main`. `main` gets one `Finish vX.Y.Z` commit that both sets `X.Y.(Z+1)-dev` and cuts the `[X.Y.Z]` section, pushed with the deploy key.
  - the deploy-key bypass lets that push through the copy of `main`'s ruleset.
  - that push starts `main`'s `on: push` CI.
  - the known_hosts that `finish-release` builds from `GET /meta` lets SSH verify the host with `StrictHostKeyChecking=yes`.
  - a candidate moves `main` and leaves the changelog alone. The release after it only cuts the changelog.
  - a skipped version or a mistyped tag fails the finish run and leaves `main` alone. An admin can delete that tag, and a non-admin can't move or delete any `v*` tag.
  - re-running a finish run after it succeeded pushes nothing.
  - on a branch other than `main`, a workflow with one `workflow_dispatch` job that declares `environment: release` and has no `if`, dispatched on that branch, is refused by the environment's branch policy, and none of its steps runs.
  - `Release` dispatched from a branch other than `main` skips `finish`.
- `edgezero --version` prints the manifest version, and `edgezero healthcheck ... --version <n>` still parses.
- `npm run lint`, `npm run format` and `npm run build` in `docs/` pass.
- The first release from the Releases page closes #584.

[ts-adoption]: https://github.com/IABTechLab/trusted-server/blob/82a614632aef934cc2add01e5058f2fb6cfc85a3/docs/superpowers/specs/2026-12-19-release-versioning-adoption-design.md
