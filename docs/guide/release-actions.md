# Release actions

This guide is for maintainers of EdgeZero and of projects that release with EdgeZero's release
actions. It covers cutting a release or a candidate, recovering a run that failed, and what a
repository needs before it can call the actions. [Versioning](./versioning.md) explains the
version policy itself.

## How a release works

Four composite actions under `.github/actions/` do the work. Any Cargo workspace whose members
share one version can call them.

| Action                  | What it does                                                                                                                                |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| `set-workspace-version` | Sets the workspace version and refreshes the lockfiles. For a release, it also starts the release's changelog section.                      |
| `open-release-pr`       | Computes the next release or candidate version from the newest tag and opens its PR, or rebuilds that PR when the base branch has moved.    |
| `finish-release`        | After the release PR merges, tags the merge commit, creates the GitHub release and opens the PR that moves to the next development version. |
| `verify-release-tag`    | Fails a tag-triggered job when the tag isn't a release or candidate tag, or doesn't match the workspace version.                            |

`open-release-pr` and `finish-release` run `set-workspace-version` themselves. EdgeZero calls the
other three from three workflows:

- **Prepare release** (`release-prepare.yml`) runs `open-release-pr` when a maintainer starts it.
- **Release** (`release.yml`) runs `finish-release` on every push to `main` that changes
  `Cargo.toml`.
- **Release tag guard** (`release-tag-guard.yml`) runs `verify-release-tag` on every pushed `v*`
  tag.

Each release and each candidate takes two PRs. `main` takes changes only through PRs, and a squash
merge gives the release commit a new SHA, so the tag can only be made after the release PR merges.
The second PR, `Start <N> development`, moves `main` to the next development version:

```text
main 1.4.1-dev ── Release v1.5.0 ──┬── Start 1.5.1-dev development ── 1.5.1-dev
                                   │
                               tag v1.5.0
```

Nobody types a version number. A maintainer picks `patch`, `minor` or `major`, and
`open-release-pr` computes the version from the newest `v` tag on the remote, the way `semver.inc`
in npm's `semver` package does:

| Newest tag    | `patch` | `minor` | `major` |
| ------------- | ------- | ------- | ------- |
| `v1.4.0`      | `1.4.1` | `1.5.0` | `2.0.0` |
| `v1.5.0-rc.1` | `1.5.0` | `1.5.0` | `2.0.0` |

After a tag for `X.Y.Z` or `X.Y.Z-rc.N`, the next development version is `X.Y.(Z+1)-dev`.

## Cut a release

1. **Get the changelog right first.** Fix the wording under `[Unreleased]` in ordinary PRs before
   you start. Running Prepare release again after `main` moves rebuilds the release branch, and a
   rebuild replaces any commit pushed to it by hand.
2. **Choose the size from what `[Unreleased]` lists.**
   - `patch` when it lists only fixes.
   - `minor` when it lists any addition.
   - `major` when it lists any breaking change.

   A patch release comes from `main` like any other, so it ships everything merged since the last
   tag. A `patch` over new features breaks semver, and nothing checks the choice for you.

3. **Run Prepare release** on `main` from the Actions tab, with `bump` set and `prerelease` off.
   From a terminal:

   ```sh
   gh workflow run release-prepare.yml -f bump=minor
   ```

4. **Check the PR.** The run opens `Release vX.Y.Z` from the branch `release/vX.Y.Z`. Its body
   starts with the choice and the result, such as `minor: v1.4.0 to 1.5.0`, followed by the new
   changelog section. The diff sets the version in `Cargo.toml` and the lockfiles, and moves the
   `[Unreleased]` entries under `## [X.Y.Z] - YYYY-MM-DD`, dated the UTC day the branch was built.
   GitHub refuses a PR body over about 65,536 characters, so a body over 60,000 bytes stops after
   the last whole line that fits and ends with a link to the full section in the changelog on the
   branch.
5. **Squash-merge it.** The merge starts Release, which tags the merge commit `vX.Y.Z`, creates
   the GitHub release with the changelog section as its notes, and opens
   `Start X.Y.(Z+1)-dev development`. Notes over 60,000 bytes are cut the same way, with the link
   pointing at the changelog at the tag.
6. **Merge the `Start` PR before anything else.** Until it merges, `main` still says the release
   version, even after new commits land on it, and Prepare release refuses to start:

   ```text
   main says 1.5.0, not a development version: the tag for it, or the Start development PR after that tag, is still pending
   ```

## Cut a release candidate

Run Prepare release the same way, with `prerelease` on:

```sh
gh workflow run release-prepare.yml -f bump=minor -f prerelease=true
```

- The version is the one the release would get, plus `-rc.N`. `N` is one higher than the last
  candidate tag for that version, or 1. After `v1.4.0`, `minor` gives `1.5.0-rc.1`, then
  `1.5.0-rc.2`.
- The PR is `Release vX.Y.Z-rc.N`. A candidate doesn't cut the changelog. Its PR body shows the
  `[Unreleased]` section, and the entries stay there until the release.
- After it merges, Release tags `vX.Y.Z-rc.N`, creates a GitHub prerelease with the `[Unreleased]`
  section as its notes, and opens `Start X.Y.(Z+1)-dev development`. After a candidate of `1.5.0`,
  `main` says `1.5.1-dev` until `1.5.0` is released. [Version order](./versioning.md#version-order)
  explains why.
- The PR review is the candidate's approval. A candidate needs no reviewer or environment of its
  own.

Use the same choice for every candidate of a version and for the release that follows it. After
`v1.5.0-rc.1`, `minor` gives `1.5.0-rc.2` with `prerelease` on and `1.5.0` with it off.

## When `main` moves while a release PR waits

When another PR merges while the release PR waits, the release PR falls behind `main`. Run Prepare
release again with the same choice. Don't use **Update branch**.

The run rebuilds `release/vX.Y.Z` as one commit on the new tip of `main` and cuts the changelog
again, so the entries merged in between land in the release's section. It force-pushes the branch,
writes the PR body again, and notes the rebuild in the job summary. Commits pushed to the branch by
hand, and edits to the PR body, are replaced.

**Update branch** would merge `main` into the release branch instead. An entry added at the end of
`[Unreleased]` lands inside the release's section, and one added directly under the heading
conflicts. Either way the PR body and the section's date stay as the first run wrote them.

Running Prepare release again when nothing has moved pushes nothing. It only writes the PR body
again.

Only one release or candidate can be in progress. While a PR from another `release/v` branch is
open, Prepare release fails and names it. To change the choice, or to switch between a release and
a candidate, close the open PR first.

**Update branch** is safe for a `Start <N> development` PR. That PR cuts no changelog, so bringing
it up to date loses nothing.

## One maintainer can release alone

The App opens the release PR and the `Start` PR, so the maintainer who started the release can
approve and merge both. Those PRs change only the version, in `Cargo.toml` and the lockfiles, and
the changelog. The code they tag was reviewed when it merged into `main`.

The App's PRs need the one approval that every PR on `main` needs. EdgeZero's `main` ruleset also
asks for an extra approval on unattributed changes, which GitHub documents only for PRs that
Copilot opens without a person.

## Recover a tagging run

Release runs in a concurrency group that never cancels a run in progress. GitHub keeps only one
pending run per group, though: when a new run arrives, it cancels the older pending one. So a
tagging run can end cancelled as well as failed.

To recover, re-run that run. Open the Release run for the push that merged the release PR and
choose **Re-run all jobs**. Only the run of the push that set the version can tag that commit, and
a re-run keeps that push as its event. The run of any other push can't tag it.

Until the re-run succeeds:

- A Release run for a later push that changed `Cargo.toml` but kept the version fails with:

  ```text
  this push did not set 1.5.0: main already said 1.5.0 at <sha>, before the push. Re-run the run of the push that set 1.5.0 to tag it
  ```

- A retried run for an older push fails with:

  ```text
  main says 1.5.0, which has no tag v1.5.0: that release or candidate has not finished. Re-run the run of the push that set 1.5.0; this run can pass after it
  ```

- Prepare release refuses to start the next release or candidate, because `main` doesn't say a
  development version.

A run that was already in progress when the release PR merged can fail with the second message
while the tagging run waits in the group. That is expected. A re-run after the tagging run finishes
passes.

Re-running is safe at any point. Each step of `finish-release` skips what already exists:

- an existing tag is accepted when its `Cargo.toml` says the version.
- the GitHub release is created only when none exists for the tag.
- the `Start` PR is opened only when `main` still says the version and no such PR is open.

### When a re-run can't pass

A re-run can't help when:

- the tagging run was never created.
- the run is more than 30 days old, GitHub's limit for re-runs.
- the action failed before the tag. A re-run uses the action code at the release commit, so a fix
  merged later never reaches it.

When no tag `vX.Y.Z` exists, revert the release instead:

1. Revert the release commit in a PR and merge it. `main` says the development version again, so
   the revert's Release run stops without tagging.
2. Run Prepare release again with the same choice. It rebuilds `release/vX.Y.Z` on the new tip of
   `main`, replacing the merged branch.
3. Merge the new release PR. Its Release run tags the new release commit.

When `vX.Y.Z` exists, don't revert. The tag is permanent, and Prepare release counts the next
version from it, so it would build a different release. Create the GitHub release by hand if it is
missing. Then merge the `Start` PR, or, when none is open, set `X.Y.(Z+1)-dev` in an ordinary PR as
described under [Tags and versions](#tags-and-versions).

### When the `Start` PR was closed

If `Start X.Y.(Z+1)-dev development` was closed without merging, re-run the Release run of the
release's merge, which opens the PR again, or reopen the PR.

### Fix a wrong tag

A `v*` tag can't be fixed in place. The **Release tags are permanent** ruleset stops anyone from
moving or deleting one, and it has no bypass actors. A moved tag would give everyone who pinned it
different code under the same pin. For EdgeZero, that includes projects that run these actions
from an EdgeZero tag with their own write tokens.

The usual fix is the next release. Removing a wrong tag takes an admin who disables that ruleset
first, and the change shows in the ruleset history. Deleting the tag leaves the rest of the release
in place: its GitHub release, and the `## [X.Y.Z]` section on `main`.

`verify-release-tag` fails a tag-triggered job whose `v*` tag isn't a release or candidate tag, or
doesn't match the workspace version, so it stops a build from a bad tag. It can't remove the tag.

## What a calling repository needs

The actions work in a repository that meets these conditions.

### Workspace and changelog

- **One workspace version.** Every member of the root workspace takes its version from
  `[workspace.package] version`, with `version.workspace = true` or
  `version = { workspace = true }`, the form EdgeZero uses. The actions fail and name each member
  that doesn't.
- **Every other version string comes from the workspace version at build time**, for example
  through `env!("CARGO_PKG_VERSION")`. The actions write only `[workspace.package] version`, the
  lockfiles and the changelog. A string fixed by hand on the release branch would be lost, because
  a rebuild replaces any commit pushed to it. In EdgeZero, `edgezero --version` is the only such
  string. The versions of generated applications and test fixtures aren't the product's version,
  and the actions leave them alone.
- **Lockfiles.** The actions refresh every tracked `Cargo.lock` that records a workspace member, in
  a directory that is a workspace root, with `cargo metadata`. A lockfile that records a member
  but sits outside a workspace root gets a warning and is skipped, because Cargo never reads it.
  A lockfile that records no member is skipped without a warning, because the version never
  changes it. Keep your `--locked` checks in CI, so a lockfile that disagrees with the manifest
  fails.
- **A Keep a Changelog file.** `CHANGELOG.md`, or the file the `changelog` input names, has a
  `## [Unreleased]` heading and `## [X.Y.Z] - YYYY-MM-DD` sections. Pass an empty `changelog` to
  skip it. Link reference definitions are optional. An `[Unreleased]:` definition must have the
  form `<base>/compare/<ref>...HEAD`, and each release then updates the definitions.
- **`[Unreleased]` holds only unreleased entries.** The first release through the actions moves the
  whole section into its notes. If an earlier release left its entries there, move them under
  their own heading first.

### Tags and versions

- **At least one tag.** The next version counts from the newest tag, so the remote needs at least
  one release or candidate tag: `v` followed by `X.Y.Z` or `X.Y.Z-rc.N`. With none,
  `open-release-pr` fails with `origin has no release or candidate tag to count from`.
- **Lightweight `v` tags.** Every release and candidate tag is lightweight and starts with `v`. The
  actions ignore tags that match neither pattern, such as `1.5.0`, `v1.5.0-rc-axum.1` or
  `v1.5.0-beta.1`.
- **A development version on the base branch.** After the newest tag, `vX.Y.Z` or `vX.Y.Z-rc.N`,
  the base branch says `X.Y.(Z+1)-dev`. `open-release-pr` refuses anything but a development
  version. On a release version below the newest release tag, such as a `0.1.0` that was never
  changed, `finish-release` fails on every push that changes `Cargo.toml`.

Set the development version once, in an ordinary PR, before the workflows land. Run
`set-workspace-version` from the root of your repository, using a checkout of EdgeZero at the full
SHA you pin. For a newest tag of `v1.2.0`, the development version is `1.2.1-dev`:

```sh
git clone https://github.com/IABTechLab/edgezero.git ../edgezero
git -C ../edgezero checkout --detach <full SHA of vX.Y.Z>
../edgezero/.github/actions/set-workspace-version/scripts/set-workspace-version.sh 1.2.1-dev
```

It checks every member before it writes anything, then sets the version and refreshes the
lockfiles. A development version leaves the changelog alone. It needs `cargo`, `git`, `jq` and
`realpath`. After this, the actions set every version.

### Workflows and tokens

- **Tools.** `open-release-pr` and `finish-release` need `git`, `curl`, `jq`, `base64`, `realpath`
  and `cargo` on the runner. Set up `cargo` the way your other jobs do. `verify-release-tag` reads
  `Cargo.toml` with Bash and `awk` and needs none of the others. The actions install nothing.
- **Checkout.** Check out with `persist-credentials: false`, and run the actions from the
  repository root with no changes to tracked files. When git already has an `http.*.extraheader`,
  `open-release-pr` and `finish-release` fail with
  `git already has an http extraheader configured; check out with persist-credentials: false`.
- **Token.** Pass it as the `github-token` input, never inside a `run:` script. It needs write
  access to contents and pull requests. The actions give it to git only through the environment of
  each git command, and mask it in the logs.
- **An App token.** Use one when your workflows must start on the new PRs or the new tag. Events
  caused by `GITHUB_TOKEN` start no new workflow runs, with two exceptions: `workflow_dispatch` and
  `repository_dispatch` events still start runs, and runs for an opened or updated PR wait for a
  maintainer to approve them. A tag pushed with `GITHUB_TOKEN` starts nothing, so a tag guard or a
  tag-triggered publisher never runs.
- **With `GITHUB_TOKEN`**, turn on **Allow GitHub Actions to create and approve pull requests** in
  the repository's Actions settings. New personal repositories have it off, and organization
  repositories inherit the organization's setting.
- **One base branch.** `base-branch`, `main` by default, is where every release and candidate comes
  from. Maintenance branches aren't supported.
- **No branch named `release`.** The actions push `release/vX.Y.Z` and `release/start-<N>`, and git
  refuses both names while a branch named `release` exists. `finish-release` would hit that after it
  has pushed the tag.
- **A base branch that takes only PRs.** Its rules require a PR for every change and have no
  bypass actors. `finish-release` tags any push that sets a new version, so a direct push from
  someone who may bypass the rules would be tagged with no PR, no review and no checks. The actions
  don't check this.
- **Concurrency.** Run `open-release-pr` in a concurrency group of its own, and `finish-release` in
  another, each with `cancel-in-progress: false`.
- **Trigger.** Run `finish-release` on pushes to the base branch that change `Cargo.toml`. It fails
  on any other event or branch before it touches the remote.

## Set up the App, environment and rulesets

An org admin sets these up before the workflows merge. Each project creates its own App: an App's
private key can mint tokens for every installation of that App.

1. **The base branch ruleset.** It requires a PR for every change, and its bypass list is empty.
2. **The release App.** Create a GitHub App with the repository permissions Contents and Pull
   requests, both read and write, and install it on the repository. It needs no other permission.
3. **The `release` environment.** Limit its deployment branches to `main`. Add the variable
   `RELEASE_APP_CLIENT_ID`, holding the App's client ID, and the secret `RELEASE_APP_PRIVATE_KEY`,
   holding a private key generated for the App. Create the environment before the workflows run.
   When a job names an environment that doesn't exist, GitHub creates it with no branch policy and
   no key. The token step then fails before any write, but the new environment still needs its
   policy.
4. **Remove any `v*` tags you don't want to keep.** After the next step, deleting one takes an
   admin.
5. **Two tag rulesets**, each targeting tags that match `refs/tags/v*`:
   - **Release tag creation** restricts creations. The App is its only bypass actor.
   - **Release tags are permanent** restricts updates and deletions. It has no bypass actors.

   Bypass actors apply to a whole ruleset, so the rules are split in two: the App may create `v*`
   tags, and nobody may move or delete one. The creation ruleset also blocks tags pushed with
   `GITHUB_TOKEN`, so it needs the App token.

The creation ruleset ends hand-made releases, so it goes on last, just before the workflows merge.
The actions don't need immutable releases, and EdgeZero leaves them off.

## Workflow examples

These are EdgeZero's three workflows, with the actions called from EdgeZero's repository instead
of by local path.

Pin each EdgeZero action by its full commit SHA, with the tag in a comment. The actions receive
write tokens, and a SHA doesn't depend on anyone's tag rules. Use the SHA of the newest EdgeZero
release tag that contains the actions (see
[Which EdgeZero tags have the actions](#which-edgezero-tags-have-the-actions)). In the jobs that
hold the App key, pin every other action by full SHA too, `actions/checkout` and the Rust toolchain
setup included, because those jobs hold a key that can create permanent tags.

Release tags are lightweight, so the SHA that `git ls-remote` prints for a tag is its commit:

```sh
git ls-remote https://github.com/IABTechLab/edgezero.git refs/tags/vX.Y.Z
```

### Open the release PR

`.github/workflows/release-prepare.yml`:

```yaml
name: Prepare release

on:
  workflow_dispatch:
    inputs:
      bump:
        description: Version part to increase from the newest tag.
        required: true
        type: choice
        options:
          - patch
          - minor
          - major
      prerelease:
        description: Open a release candidate instead of a release.
        type: boolean
        default: false

permissions:
  contents: read

concurrency:
  group: release-prepare
  cancel-in-progress: false

jobs:
  open-release-pr:
    name: Open release pull request
    if: github.ref == 'refs/heads/main'
    environment: release
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803 # v6.1.0
        with:
          persist-credentials: false

      - name: Create release App token
        id: app-token
        uses: actions/create-github-app-token@acaece7d8da19e4b5d04e168913c70a76932682e # v3.5.0
        with:
          client-id: ${{ vars.RELEASE_APP_CLIENT_ID }}
          private-key: ${{ secrets.RELEASE_APP_PRIVATE_KEY }}
          permission-contents: write
          permission-pull-requests: write

      - name: Retrieve Rust version
        id: rust-version
        run: echo "rust-version=$(grep '^rust ' .tool-versions | awk '{print $2}')" >> "$GITHUB_OUTPUT"
        shell: bash

      - name: Set up Rust tool chain
        uses: actions-rust-lang/setup-rust-toolchain@166cdcfd11aee3cb47222f9ddb555ce30ddb9659 # v1.17.0
        with:
          cache: 'false'
          toolchain: ${{ steps.rust-version.outputs.rust-version }}

      - name: Open release pull request
        uses: IABTechLab/edgezero/.github/actions/open-release-pr@<full SHA of vX.Y.Z> # vX.Y.Z
        with:
          bump: ${{ inputs.bump }}
          prerelease: ${{ inputs.prerelease }}
          github-token: ${{ steps.app-token.outputs.token }}
```

EdgeZero reads its Rust version from `.tool-versions`. Set up `cargo` the way your other jobs do.

### Finish the release

`.github/workflows/release.yml`:

```yaml
name: Release

on:
  push:
    branches: [main]
    paths:
      - Cargo.toml

permissions:
  contents: read

concurrency:
  group: release
  cancel-in-progress: false

jobs:
  finish-release:
    name: Finish release
    if: github.ref == 'refs/heads/main'
    environment: release
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803 # v6.1.0
        with:
          persist-credentials: false

      - name: Create release App token
        id: app-token
        uses: actions/create-github-app-token@acaece7d8da19e4b5d04e168913c70a76932682e # v3.5.0
        with:
          client-id: ${{ vars.RELEASE_APP_CLIENT_ID }}
          private-key: ${{ secrets.RELEASE_APP_PRIVATE_KEY }}
          permission-contents: write
          permission-pull-requests: write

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
          create-release: true
          github-token: ${{ steps.app-token.outputs.token }}
```

`finish-release` writes its outputs, `version`, `tag`, `tag-created` and `next-version-pr-url`,
only when the run succeeds. A run that pushes the tag and then fails at the GitHub release or the
`Start` PR writes none of them, and its re-run reports `tag-created` as `false`. Start any
follow-up, such as a publisher, from the `v*` tag push or from a check that the tag exists, not
from `tag-created` alone.

When your own publisher creates GitHub releases, set `create-release` so that only one of the two
creates each release. [Trusted Server](#trusted-server-as-a-worked-example) shows how.

### Verify release tags

`.github/workflows/release-tag-guard.yml`:

```yaml
name: Release tag guard

on:
  push:
    tags: ['v*']

permissions:
  contents: read

jobs:
  verify-release-tag:
    name: Verify release tag
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v6
        with:
          persist-credentials: false

      - name: Verify release tag
        uses: IABTechLab/edgezero/.github/actions/verify-release-tag@<full SHA of vX.Y.Z> # vX.Y.Z
```

This job holds no key, so EdgeZero leaves `actions/checkout` on its major tag here. If your
release build already runs on `v*` tags, run `verify-release-tag` right after checkout in that
build, or in a job the build needs, so a tag that doesn't match stops the build.

## Inputs and outputs

`open-release-pr`:

| Input            | Default                                                 | Meaning                                                                          |
| ---------------- | ------------------------------------------------------- | -------------------------------------------------------------------------------- |
| `bump`           | required                                                | `patch`, `minor` or `major`.                                                     |
| `prerelease`     | `false`                                                 | `true` opens a candidate instead of a release.                                   |
| `github-token`   | required                                                | A token that can write contents and pull requests.                               |
| `base-branch`    | `main`                                                  | The branch every release and candidate comes from.                               |
| `changelog`      | `CHANGELOG.md`                                          | The changelog to cut for a release and to take the PR body from. Empty skips it. |
| `git-user-name`  | `github-actions[bot]`                                   | Author name of the release commit.                                               |
| `git-user-email` | `41898282+github-actions[bot]@users.noreply.github.com` | Author email of the release commit.                                              |

Outputs: `version`, the release or candidate version, and `pr-url`, the URL of the release PR.

`finish-release`:

| Input            | Default                                                 | Meaning                                                    |
| ---------------- | ------------------------------------------------------- | ---------------------------------------------------------- |
| `github-token`   | required                                                | A token that can write contents and pull requests.         |
| `create-release` | `true`                                                  | Create the GitHub release for the tag when none exists.    |
| `base-branch`    | `main`                                                  | The branch every release and candidate comes from.         |
| `changelog`      | `CHANGELOG.md`                                          | The changelog the release notes come from. Empty skips it. |
| `git-user-name`  | `github-actions[bot]`                                   | Author name of the `Start` commit.                         |
| `git-user-email` | `41898282+github-actions[bot]@users.noreply.github.com` | Author email of the `Start` commit.                        |

Outputs, written only when the run succeeds: `version`, the workspace version of the pushed commit;
`tag`, empty for a development version; `tag-created`, `true` when this run created the tag; and
`next-version-pr-url`, empty when no `Start` PR is needed.

`verify-release-tag` takes one input, `tag`, which defaults to the name of the pushed ref
(`github.ref_name`). It has no outputs.

`set-workspace-version` takes `version`, which is required, and `changelog`, which defaults to
`CHANGELOG.md`; an empty value skips it. Its output, `version`, is the version it set.

## Which EdgeZero tags have the actions

The actions ship inside EdgeZero's tags. No EdgeZero tag before its first release through these
actions contains them: `v1.1.0` and every older tag lack them. Until that release, a project that
wants them pins the full SHA of a `main` commit that has them.

Changes to the actions' inputs, outputs or behavior go in EdgeZero's changelog under the same
semver rules as the crates. [What semver covers](./versioning.md#what-semver-covers) lists them.

A project that also depends on EdgeZero's crates should pin the actions to the full SHA of the tag
its crates use, and move both pins in one PR, so both come from one EdgeZero version.

## Trusted Server as a worked example

[Trusted Server](https://github.com/IABTechLab/trusted-server) adopts all four actions, candidates
included. Its own choices are in [its adoption spec][ts-adoption], in
[IABTechLab/trusted-server#1904](https://github.com/IABTechLab/trusted-server/pull/1904), and
aren't repeated here. This is how it meets the requirements above, with the part of that spec that
covers each one:

- **`[Unreleased]` holds only unreleased entries.** `v1.2.0` added no changelog section of its own,
  so what it shipped sits under `[Unreleased]`. Trusted Server moves those entries under their own
  heading first, or its first release through the actions would ship them again (decision 6).
- **A development version on the base branch.** Its workspace version was `0.1.0` at every tag
  through `v1.2.0` and on `main`, and Dependabot's PRs change its `Cargo.toml`. With
  `finish-release` in place, the run for each of those merges would fail on `0.1.0`. Trusted Server
  moves `main` to the next development version first (decision 6).
- **A base branch that takes only PRs.** Three actors could bypass its `main` ruleset. Trusted
  Server removes them (decision 1).
- **Every other version string from the workspace version.** Its browser script hard-coded `0.1.0`
  as `window.tsjs.version`. Trusted Server takes it from the workspace version at build time
  (decision 3).
- **The App, environment and rulesets.** Trusted Server creates its own App, `release` environment
  and both tag rulesets (decision 8). Its signed-binary publication needs immutable releases, which
  EdgeZero leaves off (decision 2).
- **Pins.** It pins EdgeZero's crates by tag and the actions to the full SHA of the same tag, and
  moves both together (decision 9).
- **The tag check.** Its release build on `v*` tags is a reusable-workflow call, which can't take a
  step. So `verify-release-tag` is the first tag step of the build's `checks` job, after checkout,
  and the build needs that job. That job also runs on pushes to `main`, so the step has the
  condition `startsWith(github.ref, 'refs/tags/v')` (Phase C).

One choice changes how an action is called. Once publication is on, Trusted Server's publisher
creates the GitHub release with the signed binaries, and it refuses to run when a release or draft
for the tag already exists. So its finishing workflow passes `finish-release` this input:

```yaml
create-release: ${{ vars.RELEASE_PUBLICATION_ENABLED != 'true' }}
```

While publication is off, `finish-release` creates each release, or a prerelease for a candidate.
Once it is on, the publisher does. Exactly one of the two creates each release (decision 2).

[ts-adoption]: https://github.com/IABTechLab/trusted-server/blob/3a8681875ef3e183161efcedffef84b8962b3dcd/docs/superpowers/specs/2026-12-19-release-versioning-adoption-design.md
