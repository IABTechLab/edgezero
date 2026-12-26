# Release actions

This guide is for maintainers of EdgeZero and of projects that release with EdgeZero's release
actions. It covers cutting a release or a candidate, recovering a run that failed, and what a
repository needs before it can call the actions. [Versioning](./versioning.md) explains the
version policy itself.

## How a release works

A maintainer publishes a release from GitHub's Releases page. Publishing creates the tag, such as
`v1.5.0`, on a commit that is already on `main`. A workflow then checks the tag and pushes one
commit to `main`, `Finish v1.5.0`. That commit moves `main` to the next development version and,
for a release, moves the changelog entries the release shipped under their own heading.

Three composite actions under `.github/actions/` do the work. Any Cargo workspace whose members
share one version can call them.

| Action                  | What it does                                                                                                                                                                                        |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `set-workspace-version` | Sets the workspace version and refreshes the lockfiles.                                                                                                                                             |
| `finish-release`        | After a release or candidate tag is created, checks the tag and pushes one commit to the base branch. That commit sets the next development version and, for a release, cuts the changelog section. |
| `verify-release-tag`    | Makes the same check of a tag and writes nothing, so a tag-triggered build stops on a bad tag.                                                                                                      |

`finish-release` runs `set-workspace-version` itself. EdgeZero's Release workflow,
`.github/workflows/release.yml`, has two jobs:

- **Start release** runs on each pushed `v*` tag, such as the one the Releases page creates. It
  holds no secrets. It only starts Release again on `main`, with the tag and the UTC date of the
  push as inputs. It reads that date from when GitHub created its run, seconds after the push, so
  a job that waits past midnight UTC, or a re-run, keeps the push's date.
- **Finish release** runs in that second run, on `main`, in the `release` environment. It runs
  `finish-release` with the release deploy key. That key may push to `main` past its rules, so the
  `Finish` commit needs no PR. `finish-release` reads with the job's `github.token`.

A run started by a tag push uses the tagged commit's copy of the workflow, which may not have been
reviewed. So the job that holds the deploy key never runs on the tag event, and the finish run uses
`main`'s reviewed copy. EdgeZero publishes nothing from its tags, and its finish run already checks
the tag, so its workflow doesn't call `verify-release-tag`.

```text
main  1.4.1-dev ── PRs ──┬── Finish v1.5.0-rc.1 ── 1.5.1-dev ── PRs ──┬── Finish v1.5.0 ── 1.5.1-dev
                         │                                            │
                  tag v1.5.0-rc.1                                tag v1.5.0
```

Each tag goes on a `main` commit, and its `Finish` commit lands after it. The manifest at the tag
still says the development version `main` had, so `v1.5.0-rc.1` says `1.4.1-dev` and `v1.5.0`
says `1.5.1-dev`. [What the manifest at a tag says](./versioning.md#what-the-manifest-at-a-tag-says)
explains what that means for users. `Finish v1.5.0` only cuts the changelog, because the candidate
already moved `main` to `1.5.1-dev`.

### Which tags pass the check

`finish-release` and `verify-release-tag` make the same check. A tag passes when:

- it is `v` followed by a release version, `X.Y.Z`, or a candidate version, `X.Y.Z-rc.N`.
- it is a lightweight tag on the remote, and its commit is on the base branch.
- no other release or candidate tag on the remote sorts above it.
- it follows the newest other tag. It is the next patch, minor or major release after that tag,
  as `semver.inc` in npm's `semver` package computes them, or a candidate of one of them. A
  candidate's `N` is one above the newest candidate tag of that version, or 1.

The first release or candidate tag in a repository only needs the first three. The check ignores
tags that match neither pattern, such as `1.5.0`, `v1.5.0-rc-axum.1` or `v1.5.0-beta.1`.

| Newest tag    | Tags that pass                                          |
| ------------- | ------------------------------------------------------- |
| `v1.4.0`      | `v1.4.1`, `v1.5.0` and `v2.0.0`, each also with `-rc.1` |
| `v1.5.0-rc.1` | `v1.5.0`, `v1.5.0-rc.2`, `v2.0.0` and `v2.0.0-rc.1`     |

After a tag for `X.Y.Z` or `X.Y.Z-rc.N`, the next development version is `X.Y.(Z+1)-dev`.

## Cut a release

1. **Get the changelog right first.** Fix the wording under `[Unreleased]` in ordinary PRs before
   you publish. The finish run moves `[Unreleased]` as the tagged commit has it.
2. **Choose the size from what `[Unreleased]` lists.**
   - `patch` when it lists only fixes.
   - `minor` when it lists any addition.
   - `major` when it lists any breaking change.

   A patch release comes from `main` like any other, so it ships everything merged since the last
   tag. The check accepts any of the next versions, so it can't tell you that the size is wrong.
   A `patch` over new features breaks semver.

3. **Publish the release.** On the Releases page, draft a new release. Type the new tag, such as
   `v1.5.0`, target `main`, and publish. The notes are whatever you publish, for example GitHub's
   generated notes. The finish run doesn't write them.
4. **Check the Release run.** Publishing pushes the tag, which starts a Release run with the
   Start release job. That job starts a second Release run on `main`, with the Finish release job.
   When it passes, `main` has a new commit, `Finish vX.Y.Z`, pushed with the deploy key. It sets
   `X.Y.(Z+1)-dev`, unless `main` says that already, and moves the `[Unreleased]` entries under
   `## [X.Y.Z] - YYYY-MM-DD`, dated the UTC day of the tag push. `main`'s CI runs on it like on
   any other push.

One maintainer can release alone. Publishing a release needs no approval, and the `Finish` commit
needs no PR.

## Cut a release candidate

Publish the same way, with a candidate tag such as `v1.5.0-rc.1`, and choose **Set as a
pre-release**. The tag is the version the release would get, plus `-rc.N`. `N` is one above the
newest candidate tag of that version, or 1.

- A candidate moves `main` like a release does. After `v1.5.0-rc.1`, `main` says `1.5.1-dev`
  until `1.5.0` is released. [Version order](./versioning.md#version-order) explains why.
- A candidate leaves the changelog alone. Its entries stay under `[Unreleased]` until the release.
- A second candidate of the same version, and the release that follows, find `main` at
  `1.5.1-dev` already. The release's `Finish` commit only cuts the changelog, and a second
  candidate's run pushes nothing.

## Publish one release at a time

Wait for a release's Release runs to finish before you publish the next tag.

A finish run checks its tag only once the checkout and the Rust setup are done, about a minute
after it starts. If the next tag exists by then, the check fails, because the newer tag sorts above
the earlier one. The earlier release's `Finish` commit never lands. Later, the next release's
`Finish` commit cuts both releases' `[Unreleased]` entries under the next release's heading.

The finish job runs in the concurrency group `release`, which never cancels a run in progress. Two
finish runs don't cancel each other: one runs and the other waits. GitHub keeps only one waiting
run per group, though, so a third run that arrives while one runs and one waits cancels the waiting
one. The cancelled run's release ends the same way.

Re-running the earlier run doesn't help, because its tag is no longer the newest and fails the
check. Don't delete the earlier tag or its release, because both are right. Instead, open a PR that
moves the earlier release's entries out of the next release's section and under their own heading,
`## [X.Y.Z] - YYYY-MM-DD`, dated the UTC day of the earlier tag's push. If the changelog has link
reference definitions, update them the way a cut does.

## Recover a failed finish run

Most failures happen before the push and leave `main` alone. Read the error in the Finish release
job, fix its cause, then do one of these:

- Re-run the failed Release run on `main`, the one with the Finish release job. A re-run keeps its
  inputs, the release date included. It checks out the commit it first ran on, so the workflow and
  the `finish-release` entry script come from that commit. In EdgeZero, which calls the action by
  local path, the scripts that entry script runs after it checks out `main`'s tip, such as
  `set-workspace-version`, come from the tip.
- Run Release from the Actions tab on `main`, with the tag. This uses `main`'s current workflow and
  actions, so it picks up a fix merged since. Give the UTC date of the tag push as `release-date`,
  or the changelog heading gets today's date:

  ```sh
  gh workflow run release.yml --ref main -f tag=vX.Y.Z -f release-date=YYYY-MM-DD
  ```

Run Release on `main`. On any other branch the finish job is skipped. If the Start release job
failed, no finish run exists, so run Release by hand.

Re-running is safe at any point. A run after one that succeeded finds the version set and the
heading present, and pushes nothing. When `main` moves between a run's read and its push, the run
builds its commit again on the new tip, up to three times in all.

### When `[Unreleased]` changed after the tag

If a PR changed `[Unreleased]` between the tag and the finish run, the run can't tell which entries
the tag shipped. It pushes the version change, if there is one, cuts nothing and fails:

```text
[Unreleased] at vX.Y.Z differs from main, so the run cut no changelog section. Move the entries vX.Y.Z shipped under ## [X.Y.Z] - YYYY-MM-DD in a pull request, then re-run this run.
```

Open a PR that adds `## [X.Y.Z] - YYYY-MM-DD` below `## [Unreleased]`, with the date from the
message, and moves the entries the tag shipped under it. Entries merged after the tag stay under
`[Unreleased]`. If the changelog has link reference definitions, update them the way a cut does
(see [Workspace and changelog](#workspace-and-changelog)). After the PR merges, re-run the failed
run. It finds the heading and passes without pushing.

### Fix a wrong tag

A tag that fails the check moves nothing. Its finish run fails before it writes, with one of these
messages:

```text
'v1.5' is not a release or candidate tag: v followed by X.Y.Z or X.Y.Z-rc.N
v1.5.0 is an annotated tag; release and candidate tags must be lightweight
v1.5.0 is not on main: its commit <sha> is not an ancestor of main's tip <sha> (compare status: diverged)
v1.5.0 is not the newest tag on origin: v1.20.0 sorts above it. If v1.20.0 was published after v1.5.0 on purpose, v1.5.0 is right: keep it, and move the entries v1.5.0 shipped under their own ## [1.5.0] heading in a pull request. Otherwise one of the two tags is wrong, and a repository admin can delete it and its release.
v1.20.0 does not follow v1.4.0, the newest other tag on origin: the next tag is one of v1.4.1, v1.4.1-rc.1, v1.5.0, v1.5.0-rc.1, v2.0.0 or v2.0.0-rc.1. A repository admin can delete the tag and its release; the next release needs the right tag.
```

If a tag fails only because a newer tag was published right after it, the tag is right. See
[Publish one release at a time](#publish-one-release-at-a-time) instead.

The tag stays until a repository admin deletes it, because the tag ruleset lets only admins move
or delete a `v*` tag. A wrong release or candidate tag that sorts above every other, such as
`v1.20.0` after `v1.4.0`, matters most. While it is the newest tag, every tag that sorts below it
fails the check, the right next tag included. A repository admin deletes the tag and its GitHub
release, for example with:

```sh
gh release delete v1.20.0 --cleanup-tag
```

Then publish the right tag.

## What a calling repository needs

The actions work in a repository that meets these conditions.

### Workspace and changelog

- **One workspace version.** Every member of the root workspace takes its version from
  `[workspace.package] version`, with `version.workspace = true` or
  `version = { workspace = true }`, the form EdgeZero uses. The actions fail and name each member
  that doesn't. `[workspace.package]` sets `version` on one line, to a string in double or single
  quotes, with any spacing and an optional comment. The actions treat a multi-line string, or a
  string with an escape, as no version.
- **Every other version string comes from the workspace version at build time**, for example
  through `env!("CARGO_PKG_VERSION")`. The actions write only `[workspace.package] version`, the
  lockfiles and the changelog. The manifest at a tag says the development version before the tag,
  so a project that ships built artifacts runs `set-workspace-version` with the tag's version in
  its build job, before it builds. Its artifacts then report the release version.
  [Verify a tag and build from it](#verify-a-tag-and-build-from-it) shows how. In EdgeZero,
  `edgezero --version` is the only such string, and EdgeZero ships no artifacts. The versions of
  generated applications and test fixtures aren't the product's version, and the actions leave
  them alone.
- **Lockfiles.** The actions refresh every tracked `Cargo.lock` that records a workspace member, in
  a directory that is a workspace root, with `cargo metadata`. A lockfile that records a member
  but sits outside a workspace root gets a warning and is skipped, because Cargo never reads it.
  A lockfile that records no member is skipped without a warning, because the version never
  changes it. Keep your `--locked` checks in CI, so a lockfile that disagrees with the manifest
  fails.
- **A Keep a Changelog file.** `CHANGELOG.md`, or the file the `changelog` input names, has a
  `## [Unreleased]` heading and `## [X.Y.Z] - YYYY-MM-DD` sections. Pass an empty `changelog` to
  skip it. Link reference definitions are optional. An `[Unreleased]:` definition must have the
  form `<base>/compare/<ref>...HEAD`. A cut then rewrites it to `<base>/compare/vX.Y.Z...HEAD`
  and adds `[X.Y.Z]: <base>/compare/<ref>...vX.Y.Z` below it.
- **`[Unreleased]` holds only unreleased entries.** The first release through `finish-release`
  moves the whole section under its own heading. If an earlier release left its entries there,
  move them under their own heading first.

### Tags and versions

- **Lightweight `v` tags on the base branch.** Every release and candidate tag is a lightweight
  tag that starts with `v`, on a commit on the base branch. The Releases page creates lightweight
  tags.
- **A development version on the base branch.** Before the first tag the actions see, the base
  branch says a development version. After the newest tag, `vX.Y.Z` or `vX.Y.Z-rc.N`, that is
  `X.Y.(Z+1)-dev`. On a release version, such as a `0.1.0` that was never changed,
  `finish-release` fails:

  ```text
  main says 0.1.0, not a development version, so vX.Y.Z cannot finish on it
  ```

Set the development version once, in an ordinary PR, before the finish workflow lands. Run
`set-workspace-version` from the root of your repository, using a checkout of EdgeZero at the full
SHA you pin. For a newest tag of `v1.2.0`, the development version is `1.2.1-dev`:

```sh
git clone https://github.com/IABTechLab/edgezero.git ../edgezero
git -C ../edgezero checkout --detach <full SHA of vX.Y.Z>
../edgezero/.github/actions/set-workspace-version/scripts/set-workspace-version.sh 1.2.1-dev
```

It checks every member before it writes anything, then sets the version and refreshes the
lockfiles. It never touches the changelog. After this, the finish workflow sets every version on
the base branch.

### Workflows and tokens

- **Tools.** Every action needs `git` and `jq`. `finish-release` and `verify-release-tag` also
  need `curl` and `base64`. `finish-release` and `set-workspace-version` also need `cargo` and
  `realpath`. `finish-release` also needs `ssh`. Set up `cargo` the way your other jobs do. The
  actions install nothing.
- **Checkout.** Check out with `persist-credentials: false`. `finish-release` and
  `verify-release-tag` read tags and branches from `origin` with their own token. When git already
  has an `http.*.extraheader`, they fail with:

  ```text
  git already has an http extraheader configured; check out with persist-credentials: false
  ```

  A default shallow checkout is enough, because the actions fetch what they read from `origin`.
  `finish-release` runs from the repository root, with no changes to tracked files, on the commit
  the run is for.

- **Token.** `finish-release` and `verify-release-tag` only read with their `github-token`, so
  the default `github.token` works with `contents: read`. If you pass another token, pass it as
  the input, never inside a `run:` script. The actions give it to git only through the environment
  of each git command, and mask it in the logs.
- **Deploy key.** `finish-release` uses its `deploy-key` input only to push. Pass the private key
  of a deploy key with write access from a secret, never inside a `run:` script. The base branch's
  ruleset needs the bypass actor "Deploy keys", so the push gets past its rules. The action masks
  the key, removes it from its own environment, so no command it runs sees it, and writes it to a
  file in `RUNNER_TEMP`. It pushes over SSH and checks the host against the SSH keys that GitHub's
  API lists at `GET /meta`, and no others. It gives up on a connection that doesn't open within
  30 seconds. It removes the key and known_hosts files on every exit the shell handles. A SIGKILL,
  such as the one that ends a cancelled job after its grace period, leaves them in `RUNNER_TEMP`.
  A push with a deploy key starts the base branch's CI like any other push, which a push with
  `GITHUB_TOKEN` wouldn't. That is why `finish-release` pushes with a deploy key.
- **Temporary directory.** `finish-release` writes those files to `RUNNER_TEMP`, or `TMPDIR`
  without it, or `/tmp`. That directory must be an absolute path of letters, digits, `.`, `_`, `-`
  and `/`, because ssh expands `%`, `~` and whitespace in the paths it is given, and it must be
  outside the checkout and `GITHUB_WORKSPACE`. Otherwise the action fails before it writes the
  key. GitHub's runners meet both conditions.
- **A finish job on the base branch.** `finish-release` fails before it touches the remote unless
  `GITHUB_REF` is `refs/heads/<base-branch>`. A job on the tag push, without the key, starts the
  finish job with `workflow_dispatch`, as EdgeZero's workflow does. Events caused by
  `GITHUB_TOKEN` start no new workflow runs, except `workflow_dispatch` and `repository_dispatch`,
  so that job can use `GITHUB_TOKEN` with `actions: write`. Run the finish job in a concurrency
  group with `cancel-in-progress: false`.
- **One base branch.** `base-branch`, `main` by default, is where every release and candidate comes
  from. Maintenance branches aren't supported.

## Set up the deploy key, environment and rulesets

An org or repository admin does this once per repository, before the finish workflow merges.

1. **The key pair.** Generate a key pair with no passphrase:

   ```sh
   ssh-keygen -t ed25519 -N "" -C "<owner>/<repo> release" -f release-deploy-key
   ```

2. **The deploy key.** In the repository's Settings, under Deploy keys, add
   `release-deploy-key.pub` with the title `Release` and **Allow write access**.
3. **The `release` environment.** Limit its deployment branches to `main`. Add the secret
   `RELEASE_DEPLOY_KEY` to the environment, holding the contents of `release-deploy-key`. Then
   delete both local files. Store the key only as a secret of the `release` environment. Never add
   `RELEASE_DEPLOY_KEY` as a repository or organization secret: a job on any branch could read
   it there, without the environment's branch policy, and the workflow falls back to it when the
   environment lacks the secret. Create the environment before the workflow runs. When a job names
   an environment that doesn't exist, GitHub creates it with no branch policy and no key.
   `finish-release` then fails on the empty `deploy-key` before any write, but the new environment
   still needs its policy.
4. **The base branch ruleset.** Add the bypass actor "Deploy keys", with bypass mode "always", the
   only mode GitHub offers for deploy keys. Its rules don't change. The key's push then skips the
   PR, review and status-check rules. This bypass admits every deploy key with write access, not
   only the release key, so keep the release key the repository's only write key. Read-only keys
   can't push at all. EdgeZero's existing `EDGEZERO_DEPLOY_KEY` is read-only, and its `main`
   ruleset has no other bypass actor.
5. **The tag ruleset "Release tags are permanent".** Target tags matching `refs/tags/v*`, with the
   rules `update` and `deletion`, which restrict updates and deletions. Its only bypass actor is
   the role "Repository admin", so an admin can delete a wrong tag. Anyone who can publish a
   release can still create a `v*` tag. So can the release key, but it can't move or delete one.

A moved tag would give everyone who pinned it different code under the same pin. For EdgeZero,
that includes projects that run these actions from an EdgeZero tag with their own deploy keys.
The actions don't need immutable releases, and EdgeZero leaves them off.

### Rotation

The key doesn't expire, and the finish job pushes with the key itself, not with a short-lived
token. A leaked key can push to the base branch past its rules until an admin deletes it. To
rotate it, generate a new key pair, add the new public key as a deploy key with write access,
replace the `RELEASE_DEPLOY_KEY` secret in the `release` environment, then delete the old deploy key
and both new local key files.

## Workflow examples

Pin each EdgeZero action by its full commit SHA, with the tag in a comment. `finish-release`
receives a key that can push past the base branch's rules, and a SHA doesn't depend on anyone's
tag rules. Use the SHA of the newest EdgeZero release tag that contains the actions (see
[Which EdgeZero tags have the actions](#which-edgezero-tags-have-the-actions)). The examples pin
every other action by full SHA too, `actions/checkout` and the Rust toolchain setup included. Do
the same at least in every job that holds a key or a write token.

Release tags are lightweight, so the SHA that `git ls-remote` prints for a tag is its commit:

```sh
git ls-remote https://github.com/IABTechLab/edgezero.git refs/tags/vX.Y.Z
```

### Finish a release

`.github/workflows/release.yml`, EdgeZero's workflow with `finish-release` called from EdgeZero's
repository instead of by local path:

```yaml
name: Release

on:
  push:
    tags: ['v*']
  workflow_dispatch:
    inputs:
      tag:
        description: The release or candidate tag to finish.
        required: true
        type: string
      release-date:
        description: Date of a release's changelog heading, YYYY-MM-DD, or empty for today in UTC.
        required: false
        default: ''
        type: string

permissions: {}

jobs:
  start:
    name: Start release
    if: github.event_name == 'push'
    runs-on: ubuntu-latest
    timeout-minutes: 5
    permissions:
      actions: write
    steps:
      - name: Dispatch the finish run on main
        env:
          GH_TOKEN: ${{ github.token }}
          GH_REPO: ${{ github.repository }}
          TAG: ${{ github.ref_name }}
        # GitHub creates this run seconds after the push. Its creation date, unlike
        # the clock, stays the push's date when the job waits past midnight UTC
        # or is re-run.
        run: |
          created=$(gh api "repos/$GH_REPO/actions/runs/$GITHUB_RUN_ID" --jq .created_at)
          if [[ ! "$created" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T ]]; then
            echo "::error::could not read when run $GITHUB_RUN_ID was created"
            exit 1
          fi
          gh workflow run release.yml --ref main -f tag="$TAG" -f release-date="${created:0:10}"
        shell: bash

  finish:
    name: Finish release
    if: github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main'
    environment: release
    runs-on: ubuntu-latest
    timeout-minutes: 15
    permissions:
      contents: read
    concurrency:
      group: release
      cancel-in-progress: false
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803 # v6.1.0
        with:
          persist-credentials: false

      - name: Retrieve Rust version
        id: rust-version
        run: echo "rust-version=$(grep '^rust ' .tool-versions | awk '{print $2}')" >> "$GITHUB_OUTPUT"
        shell: bash

      - name: Set up Rust tool chain
        uses: actions-rust-lang/setup-rust-toolchain@166cdcfd11aee3cb47222f9ddb555ce30ddb9659 # v1.17.0
        with:
          cache: 'false'
          toolchain: ${{ steps.rust-version.outputs.rust-version }}

      - name: Finish release
        uses: IABTechLab/edgezero/.github/actions/finish-release@<full SHA of vX.Y.Z> # vX.Y.Z
        with:
          tag: ${{ inputs.tag }}
          release-date: ${{ inputs.release-date }}
          deploy-key: ${{ secrets.RELEASE_DEPLOY_KEY }}
```

The finish job keeps `contents: read`. `finish-release` reads with the default `github.token` and
pushes with the deploy key. The concurrency group is set on the finish job, not on the workflow.
The timeouts stop a hung job long before GitHub's default of six hours, so a hung finish job
doesn't hold the `release` group that long. The start job passes the UTC date of the tag push,
which it reads from when GitHub created its run. So a start job that waits past midnight UTC, a
re-run of it and a re-run of the finish run all keep the release's date. EdgeZero reads its Rust
version from `.tool-versions`. Set up `cargo` the way your other jobs do.

The start job's `gh workflow run` must name the file the workflow lives in. Trusted Server already
has a `release.yml`, so it puts this workflow in a file of its own and names that file.

### Verify a tag and build from it

A project that builds and ships artifacts from its tags checks each tag before it builds, and
builds with the tag's version. `.github/workflows/release-build.yml`:

```yaml
name: Release build

on:
  push:
    tags: ['v*']

permissions:
  contents: read

jobs:
  checks:
    name: Check release tag
    runs-on: ubuntu-latest
    outputs:
      version: ${{ steps.tag.outputs.version }}
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803 # v6.1.0
        with:
          persist-credentials: false

      - name: Verify release tag
        id: tag
        uses: IABTechLab/edgezero/.github/actions/verify-release-tag@<full SHA of vX.Y.Z> # vX.Y.Z

  build:
    name: Build
    needs: checks
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803 # v6.1.0
        with:
          persist-credentials: false

      # Set up cargo here, the way your other jobs do.

      - name: Set the tag's version
        uses: IABTechLab/edgezero/.github/actions/set-workspace-version@<full SHA of vX.Y.Z> # vX.Y.Z
        with:
          version: ${{ needs.checks.outputs.version }}

      - name: Build
        run: cargo build --release --locked
        shell: bash
```

- `verify-release-tag` checks the pushed tag against `main` with `github.token`, which needs only
  `contents: read`. Its `version` output is the tag's version without the `v`. Make every job
  that builds or publishes need `checks`, so a mistyped or off-branch tag builds nothing. It
  can't remove the tag.
- `set-workspace-version` sets that version in the build job's checkout before the build. The
  tag's own manifest says the development version before the tag, so without this step the
  artifacts would report that. Nothing is committed or pushed.

## Inputs and outputs

These match each action's `action.yml`.

`set-workspace-version`:

| Input     | Default  | Meaning                                                                                      |
| --------- | -------- | -------------------------------------------------------------------------------------------- |
| `version` | required | The release (`X.Y.Z`), development (`X.Y.Z-dev`) or candidate (`X.Y.Z-rc.N`) version to set. |

Output: `version`, the version that was set.

`finish-release`:

| Input            | Default                                                 | Meaning                                                                                            |
| ---------------- | ------------------------------------------------------- | -------------------------------------------------------------------------------------------------- |
| `tag`            | required                                                | The release or candidate tag, `v` followed by `X.Y.Z` or `X.Y.Z-rc.N`, on the base branch.         |
| `deploy-key`     | required                                                | The private key of a deploy key with write access that may push to the base branch past its rules. |
| `github-token`   | `github.token`                                          | A token that can read the repository's contents.                                                   |
| `base-branch`    | `main`                                                  | The branch every release and candidate comes from.                                                 |
| `changelog`      | `CHANGELOG.md`                                          | The changelog whose `[Unreleased]` entries a release moves under its own heading. Empty skips it.  |
| `release-date`   | empty                                                   | The date of a release's changelog heading, `YYYY-MM-DD`. Empty means today in UTC.                 |
| `git-user-name`  | `github-actions[bot]`                                   | Author name of the `Finish` commit.                                                                |
| `git-user-email` | `41898282+github-actions[bot]@users.noreply.github.com` | Author email of the `Finish` commit.                                                               |

| Output         | Meaning                                                                       |
| -------------- | ----------------------------------------------------------------------------- |
| `version`      | The tag's version, without the `v`.                                           |
| `tag`          | The tag.                                                                      |
| `next-version` | The next development version, `X.Y.(Z+1)-dev`.                                |
| `commit`       | The SHA of the `Finish` commit this run pushed, empty when it pushed nothing. |

When `[Unreleased]` changed after the tag, `finish-release` writes its outputs and then fails.

`verify-release-tag`:

| Input          | Default           | Meaning                                                  |
| -------------- | ----------------- | -------------------------------------------------------- |
| `tag`          | `github.ref_name` | The pushed tag, `v` followed by `X.Y.Z` or `X.Y.Z-rc.N`. |
| `github-token` | `github.token`    | A token that can read the repository.                    |
| `base-branch`  | `main`            | The branch every release and candidate comes from.       |

Output: `version`, the tag's version, without the `v`.

## Which EdgeZero tags have the actions

The actions ship inside EdgeZero's tags. No EdgeZero tag contains them until the first release
after they were added to `main`. `v1.1.0` and every older tag lack them. Until that release, a
project that wants them pins the full SHA of a `main` commit that has them.

Changes to the actions' inputs, outputs or behavior go in EdgeZero's changelog under the same
semver rules as the crates. [What semver covers](./versioning.md#what-semver-covers) lists them.

A project that also depends on EdgeZero's crates should pin the actions to the full SHA of the tag
its crates use, and move both pins in one PR, so both come from one EdgeZero version.

## Trusted Server as a worked example

[Trusted Server](https://github.com/IABTechLab/trusted-server) can adopt all three actions,
candidates included. [Its adoption spec][ts-adoption], in
[IABTechLab/trusted-server#1904](https://github.com/IABTechLab/trusted-server/pull/1904), was
written for an earlier design of these actions and needs revising. This section lists only what
the actions require of Trusted Server, from reading its repository:

- **`[Unreleased]` holds only unreleased entries.** What `v1.2.0` shipped is still under
  `[Unreleased]`. Trusted Server moves those entries under their own `[1.2.0]` heading first.
  Otherwise its first release through `finish-release` would move them into the new release's
  section.
- **A development version on `main`.** Its workspace version is `0.1.0` on `main` and at its
  newest tag, `v1.2.0`. It sets `1.2.1-dev` once with `set-workspace-version`, in an ordinary PR.
- **Its own deploy key and `release` environment.** It has no deploy keys today, so the release
  key would be its only one. Its `main` ruleset gets the bypass actor "Deploy keys". That ruleset
  already has three other bypass actors. They don't affect the actions, because `finish-release`
  acts only on tags.
- **A finish workflow in the shape of EdgeZero's**, with a start job on its `v*` tags and a finish
  job on its `main`.
- **Its tags and releases.** While its publication is off, its maintainers release from the
  Releases page as EdgeZero's do. Once publication is on, its publisher creates the GitHub release
  with the signed binaries, and it refuses to run when a release or draft for the tag already
  exists. Its maintainers then push only the tag. Its adoption spec decides how.
- **Its build sets the tag's version.** Its tag-triggered build runs `set-workspace-version` with
  the tag's version before it builds, so its binaries and its browser script report the release.
  Its browser script hard-codes `const VERSION = '0.1.0'` today, so it takes its version from the
  workspace version at build time instead.
- **`verify-release-tag` in its `checks` job.** That job also runs on pushes to `main`, so the step
  is limited to `v` tags. The job needs `contents: read`. Its checkout must use
  `persist-credentials: false`, or the step fails with the extraheader error. Its own refusal of
  tags on commits outside every branch stays.

  ```yaml
  - name: Verify release tag
    if: startsWith(github.ref, 'refs/tags/v')
    uses: IABTechLab/edgezero/.github/actions/verify-release-tag@<full SHA of vX.Y.Z> # vX.Y.Z
  ```

- **Its pin test accepts EdgeZero's action pins.** A test requires every `uses:` line in its
  release workflows to match `actions/<name>@v<N>`. Unless it also accepts the EdgeZero action
  pins, every release build fails.
- **One EdgeZero version.** It pins eight EdgeZero crates by tag. It pins the actions to the full
  SHA of the same tag, and moves both pins in one PR.
- **Its own tag ruleset**, the same as EdgeZero's.

[ts-adoption]: https://github.com/IABTechLab/trusted-server/blob/82a614632aef934cc2add01e5058f2fb6cfc85a3/docs/superpowers/specs/2026-12-19-release-versioning-adoption-design.md
