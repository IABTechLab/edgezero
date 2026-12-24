# Release Versioning: Tags Match the Cargo Version

## Goal and scope

At every release tag, the workspace version in `Cargo.toml` must equal the tag. Right after a release, `main` moves to the next development version. If a user pins `IABTechLab/edgezero/.github/actions/deploy-fastly@v1.2.0`, adds a git dependency with `tag = "v1.2.0"`, or runs `edgezero --version` on a build of that tag, they see `1.2.0`. A build of `main` after that release reports `1.2.1-dev`. Release candidates follow the same rule: the tag `v1.3.0-rc.1` points at a commit on `main` whose manifest says `1.3.0-rc.1`. Versions follow Semantic Versioning, and nobody types a version number: a maintainer picks `patch`, `minor` or `major`, and the action computes the version.

The same steps must work for projects built on EdgeZero. Trusted Server has the same problem today: its workspace version is `0.1.0` at every tag through `v1.2.0`. So the release steps ship as composite actions next to the deploy actions. A downstream project pins them the same way it pins `deploy-fastly`.

In scope:

- Four composite actions under `.github/actions/`. Any Cargo workspace with one shared version can call them:
  - `set-workspace-version` sets the version everywhere Cargo records it.
  - `open-release-pr` computes the next release or candidate version and opens its PR, or refreshes that PR when the base branch has moved.
  - `finish-release` runs after that PR merges. It tags the merge commit, can create the GitHub release, and opens the next development-version PR.
  - `verify-release-tag` fails a tag-triggered job whose tag disagrees with the manifest.
- EdgeZero's own workflows that call those actions.
- `edgezero --version`.
- A release GitHub App, a `release` environment that only `main` can use, and two tag rulesets.
- Documentation: a versioning page for people who use EdgeZero, a release guide for maintainers of EdgeZero and of downstream projects with Trusted Server as the worked example, and updates to the pages that show pins.

Out of scope:

- Publishing to crates.io. The owner does not want it. `publish = false` stays, and the comment at `Cargo.toml:21-27` keeps listing what blocks publishing.
- Generating changelog text from commit messages. The changelog is hand-written prose and stays that way.
- Releases from maintenance branches. Every release, patch releases included, comes from the base branch (decision 3).
- Tags for integration branches. Unreleased work is pinned by commit (decision 4).
- Immutable releases. The owner chose not to enable them (decision 6).
- The version of `crates/edgezero-test-harness`. It is a separate workspace that nothing consumes.
- Moving or recreating existing tags. The only deletion was the seven irregular tags of decision 6, and they are already gone.
- Pinning the `edgezero new` git fallback to a tag.
- Trusted Server's adoption. [Its adoption spec][ts-adoption], in IABTechLab/trusted-server#1904 and read at `82a61463`, owns Trusted Server's choices, and the change happens in Trusted Server's repository. This spec lists only what the actions require of it, and cites that spec for each of its choices.
- Updating a downstream project's EdgeZero pin when EdgeZero releases.

The last two items are listed under follow-ups.

## Decisions

The owner settled these on 2026-12-11, revised decisions 2 to 7 on 2026-12-17 and 2026-12-18, and settled the support and toolchain rules in the Documentation section on 2026-12-18. Decision 8 follows from the others. Each entry gives the answer, then the reason.

1. **Approach: the composite actions in this spec.** The owner chose "Yes, as recommended". `main` moves to a development version after each release, and nothing is published to crates.io. The alternative was the hashbrown setup, release-plz with `git_only = true`, where `main` keeps the last released version until the next release PR. It has no development-version bump, and the survey below explains why it fits EdgeZero less well. Downstream reuse widens the gap: Trusted Server's publisher rejects annotated tags, and the one release-plz tag I looked at (hashbrown's `v0.17.2`) is annotated.
2. **First aligned version: decision 3's rule applied to the newest release when the implementation is written.** On 2026-12-23 that release is `v1.1.0`, which a maintainer published by hand that day, so the version is `1.1.1-dev`. When `v1.0.1` was the newest, the owner confirmed the same rule: "but main should still will be v1.0.2-dev .. right?". Recomputing it for `v1.1.0` is my call. It applies the owner's rule and changes no policy. Hand-made releases end when the creation ruleset of decision 6 goes on. The owner chose on 2026-12-23 to land the whole implementation in #585, the PR that carries this spec, and an org admin puts the creation ruleset on before #585 merges. If a release is made by hand before then, #585 is realigned to its `X.Y.(Z+1)-dev` and gives it a changelog section before it merges. Otherwise `main` would sit below the tag, and the first release through the process would ship that release's entries again. `v1.0.0`, `v1.0.1` and `v1.1.0` stay as published, with `0.1.0` in their manifests. Users pin those tags, and moving them would change what their pins resolve to. The breaking changes merged after `v1.0.0` shipped in `v1.0.1`, and `v1.1.0` shipped one more entry marked **Breaking**. The first release through the process picks its size from what `[Unreleased]` lists at that time, like every later release. Each downstream project applies the same rule to its own newest tag. For Trusted Server on 2026-12-23 that is `v1.2.0`, giving `1.2.1-dev` (see Trusted Server as a downstream user).
3. **Development version: after a tag for `X.Y.Z` or `X.Y.Z-rc.N`, `main` becomes `X.Y.(Z+1)-dev`. Each release or candidate picks `patch`, `minor` or `major`, and the action computes the version.** The owner said: "version should on dev should 1.4.1-dev if released version 1.4.0", "1.4.2-dev if release version is 1.4.1 and so on", "i don't want to manual manage next version" and "but i want to keep to also commonly understood semantic versioning", and accepted the `patch`, `minor` or `major` choice. This replaces the next-minor rule (`X.(Y+1).0-dev`) from the 2026-12-11 answers.
   - After a release, `X.Y.(Z+1)-dev` sorts above `X.Y.Z` and below every release that can come next, whether `X.Y.(Z+1)`, `X.(Y+1).0` or `(X+1).0.0`.
   - Semantic Versioning ties a release's size to what changed: fixes only make a patch, new features a minor, breaking changes a major. Only a person knows which, so the release workflow asks for that one choice and computes the number from the newest tag. The rules are those of `semver.inc` in npm's `semver` package, checked with version 7.8.5. After `v1.4.0`, `patch` gives `1.4.1`, `minor` `1.5.0` and `major` `2.0.0`.
   - A patch release still comes from the base branch and ships everything merged since the previous tag. Maintenance branches are out of scope. nushell's alternative is a plain patch bump with no suffix (`0.117.1`). It reads like a real release, and that is the confusion the `-dev` suffix exists to prevent.
4. **Release candidates: `X.Y.Z-rc.N`, released through a PR on `main` like a release.** The owner chose "Add an RC path now" on 2026-12-11 and added: "previous tags without v should be ignored. tags should always have v". On 2026-12-17 the owner replaced the branch-snapshot design ("Snapshot any branch", "Approve each candidate" and "Keep tag-only, defer TS"), saying "why we need those branches .. i don't want ot manage them", "are we doing somehing less standard .. maybe we should adopt better policy" and "but i want to keep to also commonly understood semantic versioning". On 2026-12-18 the owner accepted no tags for integration branches and the PR review as a candidate's approval, and chose "move main to 1.5.1-dev" for `main` after a candidate of `1.5.0`.
   - A maintainer runs the release workflow with the same `patch`, `minor` or `major` choice and `prerelease` set. `open-release-pr` computes `X.Y.Z` as for a release, appends `-rc.N` with `N` one higher than the last candidate tag for `X.Y.Z`, and opens a PR that sets that version. After it merges, `finish-release` tags the merge commit and opens the PR that moves `main` to `X.Y.(Z+1)-dev`. The manifest at every tag equals the tag, as semver readers expect.
   - The PR review is the approval. Candidates need no environment and no reviewer of their own, because the App creates tags only from `finish-release` on `main`, after a reviewed PR merged. That holds because nobody may bypass the `main` ruleset (see What a calling repository needs).
   - One maintainer may release alone. The App opens the release and bump PRs, so the maintainer who starts a release may approve and merge them. Those PRs only change version lines and move the changelog, and the code they tag was reviewed when it merged into `main`. The owner chose "One maintainer is enough" on 2026-12-18.
     - The `main` ruleset also has `require_extra_approval_for_unattributed_changes` on. GitHub's [rules for rulesets](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets) page documents it, as a public preview, for PRs that Copilot opens without a person, and names no other app. So the App's PRs should need the one approval the ruleset asks for. Dependabot's PRs #440, #442, #456 and #497 merged with one.
     - The fork trial checks the count. If the App's PRs need two, the setting comes off the `main` ruleset before the first release, so one maintainer can still release alone. That also drops the extra approval for Copilot's unattributed PRs. A different commit author would not help, because GitHub describes the setting by who opens the PR. This fallback is my call, made to keep the owner's choice. The release guide states the count the trial found.
   - Integration branches get no tags. Unreleased work is pinned by commit, `rev = "<sha>"`, the usual Cargo way. This replaces the hand-made `v0.0.12-rc-*` tags. EdgeZero's creation ruleset (decision 6) blocks hand-made `v*` tags in EdgeZero, and Trusted Server's own tag rulesets do the same once it adds them. Trusted Server replaces its integration-branch tags with a preview build that a maintainer starts by hand ([its adoption spec][ts-adoption], decision 7).
   - Every new tag starts with `v`. Earlier tags without one, such as `ts-axum-rc-20261111`, are ignored by every lookup.
   - Trusted Server adopts candidates too ([its adoption spec][ts-adoption], decision 7). Its release build refuses tags on commits outside every branch, and candidate commits are on `main`.
   - After a candidate of `1.5.0`, `main` says `1.5.1-dev`, which semver orders above `1.5.0` itself. The release of `1.5.0` then moves `main` from `1.5.1-dev` down to `1.5.0`, and its bump PR moves it back to `1.5.1-dev`. The alternatives were to keep `1.5.0-rc.1` on `main` or to move it to `1.5.0-rc.1.dev`, which semver orders between `rc.1` and `rc.2`.
5. **GitHub App: create one for EdgeZero releases.** The owner chose a GitHub App with two tag rulesets. An org admin creates it. Its client ID and private key live in the `release` environment, whose deployment-branch policy admits only `main`, so no other branch can mint its token. The `release-candidate` environment of the 2026-12-11 design is dropped with decision 4's revision. Without an App, a maintainer would have to approve the CI runs on every release PR and bump PR, and a tag pushed with `GITHUB_TOKEN` starts no workflows (see Token below). Every action takes the token as an input, so this choice changes no action code.
   - The App gets no `workflows` permission. A refresh force-pushes `release/v<V>` from an older base onto a newer `main`. If `main` changed a file under `.github/workflows/` in between, GitHub may refuse that push from an App without the permission, even though the release commit touches no workflow. Nothing here has tested how GitHub treats it.
   - The fork trial checks it (see Verification). If GitHub accepts the push, nothing changes. If it refuses, `open-release-pr` step 9 would tell the maintainer to run the workflow again, and every run would be refused the same way. So #585 does not merge, and this spec goes back to review to choose a fix. One fix grants the App `workflows: write`, which widens what a leaked key can do. The other has a refresh close the stale PR and push a fresh branch, which changes `open-release-pr`. Either one is recorded here and in Trusted Server's section, because its App would need the same.
6. **Tag rulesets: two rulesets on `refs/tags/v*`, without immutable releases.** The owner chose "App + 2 rulesets, not immutable". Bypass actors apply to a whole ruleset, so the rules are split in two:
   - **Creation.** Only the release App may create `v*` tags. It is the ruleset's only bypass actor.
   - **Update and deletion.** Nobody may move or delete a `v*` tag. This ruleset has no bypass actors.

   The owner also chose, on 2026-12-18, to delete EdgeZero's seven irregular tags before the rulesets go on: `ts-axum-rc-20261111` and the six `v0.0.12-rc-*` tags. None has a GitHub release, the new policy makes no such tags, and Trusted Server deleted its own on 2026-12-18. Anything still pinned to one of them stops resolving. On 2026-12-23 none of the seven was on the remote any more, so the settings step only confirms it. After the rulesets are on, deleting a `v*` tag takes an admin who switches off the update-and-deletion ruleset first.

   This decision depends on decision 5. With the App as the only bypass actor, the creation ruleset would also block a `GITHUB_TOKEN` tag push. The update-and-deletion ruleset matters because downstream projects run these actions, with their own write tokens, from an EdgeZero tag. A moved tag would run different scripts under the same pin.
7. **Changelog: switch to Keep a Changelog headings and label the released text by its tags.** The owner chose "Relabel as 1.0.0" on 2026-12-11, when `v1.0.0` was the only release since the last heading. `v1.0.1` followed on 2026-12-16 and `v1.1.0` on 2026-12-23, and applying the same rule to them is my call. The headings become `## [Unreleased]` and `## [X.Y.Z] - YYYY-MM-DD`. Trusted Server already uses them, so one changelog step serves both projects.
   - Today `CHANGELOG.md` has one heading, `## Unreleased`. The text it held at `v1.0.0` is still there unchanged, `v1.0.1` added 240 lines and `v1.1.0` 93 more. `v1.1.0`'s lines went into four places, one of them a list that `v1.0.1` started.
   - #585 splits that text by tag: what `git show v1.0.0:CHANGELOG.md` holds goes under `## [1.0.0] - 2026-12-07`, what `v1.0.1` added goes under `## [1.0.1] - 2026-12-16`, what `v1.1.0` added goes under `## [1.1.0] - 2026-12-23`, and everything later stays under a new `## [Unreleased]` at the top. Each date is the GitHub release's UTC publication date. A release made by hand before the creation ruleset goes on gets its own section the same way, in #585.
   - A released section keeps the text its tag shipped. A change merged after a tag to text that the tag shipped goes under `[Unreleased]` as a new entry under the same `###` heading. #571 reworded two client-identity bullets that `v1.0.0` shipped, so `[1.0.0]` keeps their `v1.0.0` wording, and the next release's notes describe #571's change.
   - `scripts/check_outbound_docs_contract.mjs` finds its changelog table by the `### Platform resource metadata` heading, so the split does not break the check. That heading is in the `v1.0.0` text, so the table lands under `[1.0.0]`. Two of the script's failure messages still say "Unreleased" (lines 1850 and 1858 at `bdda74c1`), and #585 rewords them to name `[1.0.0]`.
   - The link text "Unreleased migration table" at `docs/guide/adapters/overview.md:91` then names `1.0.0`. Its `#platform-resource-metadata` anchor still resolves.
8. **Tags: lightweight and unsigned.** Release and candidate tags are lightweight, so none is signed; signing needs an annotated tag. Trusted Server's publisher requires a lightweight tag at the source commit (see Where things stand), and the same actions serve both projects. Instead of a signature, three things vouch for a tag: only the release App can create `v*` tags, nobody can move or delete them (decision 6), and `verify-release-tag` checks each one against its manifest. This follows from decisions 1 and 6 rather than from a separate answer.

## Where things stand

| Fact | Evidence |
| --- | --- |
| The workspace version has been `0.1.0` at every tag from `v0.0.1` to `v1.1.0` | `[workspace.package] version` in `Cargo.toml`, read at each tag; it is on line 29 from `v1.0.0` on |
| Ten crates inherit it | `version = { workspace = true }` in each `crates/*/Cargo.toml` except the test harness |
| Release tags are lightweight. A maintainer created each one from the GitHub Releases page, targeting `main`. The newest, `v1.1.0`, is at `bdda74c1` (#634), published on 2026-12-23. `v1.0.1` is at `05dabecf` (#582), published on 2026-12-16 | `git cat-file -t v1.1.0` returns `commit`; `gh release view v1.1.0` and `gh release view v1.0.1` |
| Every `vX.Y.Z` tag except `v0.0.5` is an ancestor of `main` | `git merge-base --is-ancestor <tag> origin/main` for each tag |
| Seven irregular candidate tags existed until decision 6: `v0.0.12-rc-axum.202611.1` to `.3`, `v0.0.12-rc-identity.202611.1`, `v0.0.12-rc-records.202611.1` and `.2`, and `ts-axum-rc-20261111`. None was on `main`, none had a GitHub release, and each said `0.1.0`. On 2026-12-23 none of them is on the remote. Older clones still hold them locally | `git ls-remote --tags origin` lists only `v0.0.1` to `v1.1.0`; `gh api repos/IABTechLab/edgezero/git/matching-refs/tags/v0.0.12-rc` and `.../tags/ts-` each return `[]` |
| `CHANGELOG.md` has one `## Unreleased` heading. `v1.0.1` added 240 lines to it, including entries marked **Breaking**. `v1.1.0` added 93 more, one of them marked **Breaking**. Since then, #571 reworded two bullets that `v1.0.0` already shipped, under `### Outbound client identities (mTLS)` | `git diff --numstat v1.0.0 v1.0.1 -- CHANGELOG.md` returns `240 0`; `git diff --numstat v1.0.1 v1.1.0 -- CHANGELOG.md` returns `93 0`; `git diff --numstat v1.1.0 d8312547 -- CHANGELOG.md` returns `7 4` |
| Six lockfiles record the versions of root-workspace members | root, `examples/app-demo`, `examples/geo-kv-prototype`, `examples/geo-spin-loader`, `crates/edgezero-test-harness/fixtures/reusable-app`, `crates/edgezero-test-harness/fixtures/request-fidelity` |
| CI already rejects a lockfile that disagrees with the manifest | `--locked` gates in `.github/workflows/format.yml` and `.github/workflows/test.yml` cover all six |
| `edgezero --version` fails | `#[command(name = "edgezero", about = "EdgeZero CLI")]` at `crates/edgezero-cli/src/args.rs:24` has no `version`; the binary prints `unexpected argument '--version'` |
| `edgezero healthcheck` and `edgezero rollback` already take a required `--version <n>`, the platform service version | `pub version: String` with `#[arg(long, required = true)]` at `crates/edgezero-cli/src/args.rs:423-425` and `:457-459` |
| `edgezero new` outside a checkout tracks `main` | The git fallbacks at `crates/edgezero-cli/src/generator.rs:317` and `:354` carry no `tag` or `rev` |
| Users pin the deploy actions by ref | `uses: IABTechLab/edgezero/.github/actions/deploy-fastly@<ref>` in `docs/guide/deploy-github-actions.md` and `docs/guide/deploy-action-adoption.md` |
| `main` requires a PR with one approval and every review thread resolved, squash merges only, linear history, and passing checks on a branch that is up to date with `main`, with no bypass actors. It also asks for an extra approval on PRs Copilot opens without a person (decision 4) | the `main` ruleset 13333642 (`deletion`, `non_fast_forward`, `pull_request` with `required_approving_review_count: 1`, `required_review_thread_resolution: true`, `require_extra_approval_for_unattributed_changes: true` and `allowed_merge_methods: [squash]`, `required_linear_history`, `required_status_checks` with `strict_required_status_checks_policy: true`) |
| Nothing protects tags | `gh api repos/IABTechLab/edgezero/rulesets` lists two rulesets, both `"target":"branch"`; `gh api repos/IABTechLab/edgezero/immutable-releases` returns `{"enabled":false,...}` |
| The pinned actionlint rejects `concurrency.queue` | actionlint 1.7.7 (`ACTIONLINT_VERSION` in `deploy-action.yml`) reports `unexpected key "queue" for "concurrency" section` |

Trusted Server, read at `c4eb9e7` on 2026-12-10 and 2026-12-11, its tags, changelog and `main` (`f6dbce7`) again on 2026-12-18, its `main` ruleset and releases on 2026-12-20, and its tags, releases, manifest and changelog at `v1.2.0` (`76d7c927`) and on `main` (`f186c25b`) on 2026-12-23:

| Fact | Evidence |
| --- | --- |
| Its workspace version is `0.1.0` at its newest tag, `v1.2.0` (lightweight, 2026-12-23), and on `main`. All eleven members inherit it | `[workspace.package] version` at line 37 of its root `Cargo.toml` at both refs; `gh api repos/IABTechLab/trusted-server/git/ref/tags/v1.2.0` returns an object of type `commit` |
| It pins eight EdgeZero crates by tag | `edgezero-* = { git = "https://github.com/IABTechLab/edgezero", tag = "v1.1.0" }` in its root `Cargo.toml`, lines 63-70 at `v1.2.0` and at `f186c25b`. At `f6dbce7` the same lines said `v1.0.1` |
| `release.yml` runs on pushes to `main` and on `v*` tags. Its `build` job calls the reusable `release-build.yml`, whose `checks` job runs first | `release.yml` lines 4-7 and 14-15; `release-build.yml` line 60 (`needs: checks`) |
| Its `checks` job refuses a tag whose commit is on no remote branch | "Refuse tags on commits outside every branch" in `release-build.yml`, with the comment "Draft creation failed with HTTP 403 in rehearsals when the tagged commit was on no branch" |
| Publication is switched off. The `release` job runs only when `vars.RELEASE_PUBLICATION_ENABLED == 'true'`, and no repository variable sets it. A maintainer created each of its three releases, `v1.0.0`, `v1.1.0` and `v1.2.0`, by hand, and none has assets | `release.yml` line 21; `publish.mjs` line 74; `gh api .../actions/variables` returns `{"total_count":0}`; run 47966086977 skipped signing and the release for `v1.0.0`; `gh release view <tag> --json author,assets` on 2026-12-20 and 2026-12-23 |
| Its publisher requires a lightweight tag at the source commit, accepts any semver tag including prereleases, and refuses to run if a release or draft for the tag exists | `scripts/release/publish.mjs`: the `semverTag` pattern at lines 19-20, "Phase 1 requires a lightweight tag at SOURCE_COMMIT", and "Release or draft already exists" at line 210 |
| It tagged integration-branch candidates by hand, on commits whose manifest did not match, and deleted those tags and their pre-releases on 2026-12-18. Its tags are now `v1.0.0`, `v1.1.0` and `v1.2.0` | `v0.1.1-rc-axum.202611.1` to `.6` and `v0.1.1-rc.202610.1` said `0.1.0`; `gh api repos/IABTechLab/trusted-server/git/matching-refs/tags/` on 2026-12-18; `gh api repos/IABTechLab/trusted-server/tags` on 2026-12-23 |
| Its rulesets target branches only, so nothing protects its tags | `gh api repos/IABTechLab/trusted-server/rulesets` lists `main` and a Copilot review ruleset, both `target: branch` |
| Its `main` ruleset requires a PR with one approval, an extra approval for unattributed changes and squash merges only. Three bypass actors may skip all of it: org admins, a repository role and one user | ruleset 4270201 on 2026-12-20: `required_approving_review_count: 1`, `require_extra_approval_for_unattributed_changes: true`, `allowed_merge_methods: [squash]`; `bypass_actors` lists `OrganizationAdmin`, `RepositoryRole` and `User`, each with `bypass_mode: always` |
| Its browser script hard-codes its version, and publisher pages read it as `window.tsjs.version` | `const VERSION = '0.1.0';` at `crates/trusted-server-js/lib/src/core/index.ts:19` and `api.version = VERSION;` at line 31, at `f6dbce7` and `v1.2.0` |
| A test requires every `uses:` line in `release-build.yml` and `release.yml` to match `actions/<name>@v<N>` | `scripts/release/phase1.test.mjs` lines 155-159, run by `release-build.yml` line 23 |
| Its changelog uses Keep a Changelog headings: `## [Unreleased]`, `## [1.1.0] - 2026-12-17`, `## [1.0.0] - 2026-12-08`, then `0.0.x` sections, followed by link reference definitions. #1799, which relabeled the older sections, merged on 2026-12-11. `v1.2.0` added no heading of its own, so what it shipped is still under `[Unreleased]` | `CHANGELOG.md` at `main`; `gh pr view 1799 --repo IABTechLab/trusted-server`; at `v1.2.0` and `f186c25b`, `[Unreleased]` holds 17 entries above `## [1.1.0] - 2026-12-17`, and `gh api repos/IABTechLab/trusted-server/compare/v1.1.0...v1.2.0` shows `CHANGELOG.md` with 49 additions and 15 deletions |
| Its second lockfile sits inside a root-workspace member, so Cargo never reads it, and Dependabot does not update it | `crates/trusted-server-openrtb-codegen/Cargo.lock`; `cargo metadata` there reports the repository root as `workspace_root`; `dependabot.yml` lines 8-9 configure cargo only at `/` |

## How other Rust projects do it

None of the projects below derives the Cargo version from the tag. Each one commits the version to `Cargo.toml` and then creates the tag from that commit, or checks the tag against it. Where they differ is who writes that commit and what `main` says between releases. I read each project's repository on 2026-12-10, and their candidate tags on 2026-12-17.

| Project | How the version gets bumped | `main` between releases |
| --- | --- | --- |
| [hashbrown](https://github.com/rust-lang/hashbrown/blob/main/.github/workflows/release-plz.yml) | release-plz runs on every push to `main` and keeps a `chore: release vX.Y.Z` PR open. After that PR merges, release-plz publishes to crates.io and then creates an annotated `vX.Y.Z` tag and the GitHub release. | the last release (`0.17.2`) |
| [uv](https://github.com/astral-sh/uv/blob/main/.github/workflows/release-prepare.yml) | A maintainer dispatches `release-prepare.yml`. It runs `scripts/release.sh`, which bumps the version with rooster, then opens a "Bump version" PR with an app token. After it merges, a maintainer dispatches `release.yml`, which reads the version from the manifest and runs `gh release create`. | the last release |
| [ripgrep](https://github.com/BurntSushi/ripgrep/blob/master/.github/workflows/release.yml) | The maintainer commits the version and pushes the tag. The release workflow fails if `Cargo.toml` disagrees with the tag. | the last release |
| [wasmtime](https://github.com/bytecodealliance/wasmtime/blob/main/.github/workflows/release-process.yml) | A monthly cron cuts a `release-<version>` branch, such as `release-52.0.0`, and opens "Bump Wasmtime to N+1" against `main`. | `53.0.0-dev`, one major ahead of the release in progress |
| [Bevy](https://github.com/bevyengine/bevy/blob/main/.github/workflows/post-release.yml) | A maintainer dispatches `post-release.yml`. It runs `cargo release <next>-dev --no-publish --no-tag --no-push` and opens "Bump Version after Release". | `0.20.0-dev`. The bump is manual and has fallen behind: `0.20.0` shipped on 2026-10-08 and `main` still says `0.20.0-dev`. |
| [nushell](https://github.com/nushell/nushell/pull/19512) | A "bump to dev version" PR follows each release. | `0.117.1`, a patch bump with no suffix |

wasmtime's version tool explains the `-dev` convention: "Development on `main` always happens on a `-dev` version so that it's clear the version is unreleased and unreleasable."

Only Bevy and wasmtime make release candidates. uv, ripgrep, hashbrown and nushell have no `-rc`, `-alpha` or `-beta` tags. Both write the candidate version into `Cargo.toml` and tag that commit, on a branch:

- Bevy's `v0.20.0-rc.2` points at "Release 0.20.0-rc.2", whose `Cargo.toml` says `0.20.0-rc.2`. The commit is on `release-0.20.0`, not on `main`.
- wasmtime's `v52.0.0-rc.1` points at "Release Wasmtime 52.0.0-rc.1 (#15586)", on `release-52.0.0`, which still says `52.0.0-rc.1`.

Each keeps one branch per release, and both publish to crates.io, which requires the manifest to carry the version. Neither tags integration branches.

hashbrown's release-plz rewrites its open release PR on every push to `main`, so the PR never falls behind. `open-release-pr` does the same each time it runs (see the Stale release PR gotcha).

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

The design below follows wasmtime and Bevy in keeping a `-dev` version on `main`. Its `-dev` version is the next patch rather than their next release (decision 3). It follows hashbrown and uv in creating the tag only after the release commit is on `main`, from the version in that commit. uv also opens its version PR from a dispatched workflow with an app token, as decision 5 does. The bump to the next development version happens in the same run as the tag, so it can't fall behind the way Bevy's did. Candidates follow Bevy and wasmtime: the candidate version is written into `Cargo.toml`, and the tag goes on that commit. They land on `main` instead of a release branch, because EdgeZero keeps no release branches (decision 4). The design is bash scripts in four composite actions, with no release tool to install or configure.

## Why the version cannot come from the tag at build time

Cargo reads the package version from the manifest. It has no hook that computes the version from git. [rust-lang/cargo#6583](https://github.com/rust-lang/cargo/issues/6583), which asks for a way to set the package version dynamically, has been open since 2019 and needs an RFC. Cargo also does not apply a version that CI rewrites before a build to the tagged tree. That tree is what EdgeZero's users get. A git dependency at `tag = "v1.2.0"` resolves the package from the commit's own `Cargo.toml`. A workflow that uses `deploy-fastly@v1.2.0` runs the action files from that commit. If CI set the version only while building release artifacts, every one of those users would still see the old version. So the tagged commit has to contain the version. The release process writes the version first and then checks the tag against it. It never derives the version from the tag.

## Design

### Version lifecycle

```
main 1.4.1-dev ─ PRs ─ "Release v1.5.0-rc.1" ─┬─ "Start 1.5.1-dev" ─ 1.5.1-dev ─ PRs ─ "Release v1.5.0" ─┬─ "Start 1.5.1-dev" ─ 1.5.1-dev
                                               │                                                        │
                                        tag v1.5.0-rc.1                                            tag v1.5.0
```

A release and a candidate each cost two PRs. The `main` ruleset requires a PR for every change, and a squash merge gives the release commit a new SHA. So the tag can only be created after the PR merges, from the commit that landed on `main`. The second PR, `Start <N> development`, moves `main` to the next development version.

### Versions and tags

- A **release version** is `X.Y.Z`, each part a number without leading zeros.
- A **development version** is `X.Y.Z-dev`. Only branches carry one. No tag does.
- A **candidate version** is `X.Y.Z-rc.N`, where `N` is a number from 1 up without leading zeros. `1.5.0-rc.1` and `1.5.0-rc.12` are candidate versions. `1.5.0-rc`, `1.5.0-rc.0`, `1.5.0-rc.01`, `1.5.0-rc-axum.1` and `1.5.0-beta.1` are not.
- A **release tag** is `v` followed by a release version. A **candidate tag** is `v` followed by a candidate version.
- Cargo and semver order them the same way: `1.4.0` < `1.4.1-dev` < `1.4.1` < `1.5.0-rc.1` < `1.5.0-rc.2` < `1.5.0-rc.10` < `1.5.0`. That order was checked with `semver.compare` from npm's `semver` 7.8.5.
- "The newest release tag" means the greatest remote tag matching `^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$`, compared part by part as base-10 numbers. Candidate tags, tags with leading zeros and tags without a leading `v` never count.
- "The newest tag" means the greatest remote release or candidate tag in semver order. Tags that match neither pattern never count.
- **The next version.** From the newest tag `T` and the maintainer's choice, the release version is `semver.inc(T, choice)`:
  - when `T` is a release `X.Y.Z`: `patch` gives `X.Y.(Z+1)`, `minor` gives `X.(Y+1).0`, and `major` gives `(X+1).0.0`.
  - when `T` is a candidate `X.Y.Z-rc.N`: `patch` gives `X.Y.Z`; `minor` gives `X.Y.0` when `Z` is 0 and `X.(Y+1).0` otherwise; `major` gives `X.0.0` when `Y` and `Z` are both 0 and `(X+1).0.0` otherwise.

  After `v1.4.0`, the choices give `1.4.1`, `1.5.0` and `2.0.0`. After `v1.5.0-rc.1`, `patch` and `minor` both give `1.5.0`, and `major` gives `2.0.0`. Those values were checked with `semver.inc` from npm's `semver` 7.8.5. A candidate adds `-rc.N` to that version, with `N` one higher than the greatest `N` among remote tags `v<X.Y.Z>-rc.<N>`, or 1 when there is none.
- After a tag for `X.Y.Z` or `X.Y.Z-rc.N`, the next development version is `X.Y.(Z+1)-dev`. The development version on `main` never feeds the computation above. It marks a build of `main` as unreleased.

### The actions

The actions live next to the deploy actions, so a downstream project pins them the same way, for example `IABTechLab/edgezero/.github/actions/finish-release@<sha or tag>`. Each action keeps its scripts in its own `scripts/` directory. Version code they share lives in `.github/actions/version-core/scripts/`, the way the deploy actions share `deploy-core`. That library sources `deploy-core/scripts/common.sh` itself, and both are found relative to the script's own path, so the scripts also run from a plain checkout.

The actions reuse what `deploy-core` already has instead of copying it:

- Its annotation, input and output helpers: `fail`, `notice`, `require_cmd`, `require_input_matching`, `canonical_path` and `append_output`. A `warning` helper is added next to `notice`.
- Its GitHub REST call. Today that call is inline in `require-github-environment`. It moves into a `github_api` helper in `common.sh`, and `require-github-environment` calls the helper too. The helper reads that action's `EDGEZERO__GITHUB__API_URL`, `EDGEZERO__GITHUB__REPOSITORY` and `EDGEZERO__GITHUB__TOKEN`.

The actions' other environment variables use the `EDGEZERO__VERSION__` prefix, because `EDGEZERO__RELEASE__` already belongs to the application-release actions. `build-app-cli` keeps its own copy of the helpers, because its output writer differs for builds that run application code.

| Action | Inputs | What it does |
| --- | --- | --- |
| `set-workspace-version` | `version`, `changelog` (default `CHANGELOG.md`, empty to skip) | Checks everything first, then writes the version, refreshes lockfiles and, for a release version, starts the changelog section. Output: `version` |
| `open-release-pr` | `bump` (`patch`, `minor` or `major`, required), `prerelease` (default `false`), `github-token`, `base-branch` (default `main`), `changelog`, `git-user-name`, `git-user-email` | Computes the next release or candidate version from the newest tag and `bump`, runs `set-workspace-version` on the base branch's tip, pushes `release/v<version>` and opens or refreshes the PR. Outputs: `version`, `pr-url` |
| `finish-release` | `github-token`, `create-release` (default `true`), `base-branch`, `changelog`, `git-user-name`, `git-user-email` | Tags the release or candidate commit, can create the GitHub release, and opens the next development-version PR. Outputs: `version`, `tag`, `tag-created`, `next-version-pr-url` |
| `verify-release-tag` | `tag` (default `${{ github.ref_name }}`) | Fails unless the tag is a release or candidate tag and the checked-out workspace version equals it |

A maintainer can also run `.github/actions/set-workspace-version/scripts/set-workspace-version.sh <version>` from a checkout.

`open-release-pr` and `finish-release` run that script directly, as a child process, with the token and the five GitHub file-command variables removed from its environment. Those are `GITHUB_ENV`, `GITHUB_OUTPUT`, `GITHUB_PATH`, `GITHUB_STATE` and `GITHUB_STEP_SUMMARY`, the list `build-app-cli` strips before it runs application code. Otherwise its own `version` output would land in the caller's output file and overwrite the caller's `version`, for example `finish-release`'s `1.1.0` with the bump's `1.1.1-dev`. Removing the token keeps it out of Cargo's environment and logs. It is not an isolation boundary: the script runs on the base branch's own tree, which passed review, and nothing unreviewed runs in the step. One `version-core` function makes that call for both actions.

### What a calling repository needs

The actions work in any repository that meets these conditions:

- Every member of the root workspace inherits `version = { workspace = true }` from one `[workspace.package] version`. The actions fail and name every member that reports a different version.
- Every other string that reports the product's version comes from the workspace version at build time. The actions write only `[workspace.package] version`, the lockfiles and the changelog, and a refresh rebuilds the release branch as one commit, which replaces any commit pushed to it by hand (`open-release-pr` step 8). The versions of generated applications and test fixtures are not the product's version, and the actions leave them alone (see `set-workspace-version`). In EdgeZero, `edgezero --version` is the only such reader, and it reads `CARGO_PKG_VERSION`.
- Every release and candidate tag is a lightweight tag that starts with `v`.
- The changelog uses Keep a Changelog headings and has a `## [Unreleased]` heading, or the caller passes `changelog: ''`. Link reference definitions are optional. When an `[Unreleased]:` definition exists, it must have the form `<base>/compare/<ref>...HEAD`.
- The job provides `git`, `curl` and `jq`. The three actions that write a version also need `cargo`, which the calling job sets up the same way its other jobs do. `verify-release-tag` needs only `bash` and `awk`. The actions install nothing.
- The token is passed to the action as an input, never interpolated into a `run:` script.
- The checkout uses `persist-credentials: false`. The actions fail if any `http.*.extraheader` is already configured.
- The token can write contents, and pull requests for `open-release-pr` and `finish-release`. It must be an App token when the caller's own workflows have to start on the new tag or on the new PRs. When the token is `GITHUB_TOKEN`, the repository setting **Allow GitHub Actions to create and approve pull requests** must be on. New personal repositories have it off, and organization repositories inherit the organization's setting.
- `base-branch` is the branch every release and candidate comes from. Maintenance branches are not supported (decision 3).
- The base branch's rules require a PR for every change and have no bypass actors. `finish-release` tags any push that sets a new version, so a direct push from someone who may bypass the rules would be tagged with no PR, no review and no checks. The actions don't check it. The release guide lists it with the repository settings.
- `open-release-pr` runs in a concurrency group of its own, and `finish-release` in another, each with `cancel-in-progress: false`.

### Remote access and credentials

The actions never read local tags. A default `actions/checkout` is shallow and fetches no tags, so a check against local tags would pass without checking anything. The actions list tags with `git ls-remote --tags origin`. To read the manifest at a tag or branch, they fetch that one ref with `--depth 1` and read the file from it. To read the manifest at a commit, they fetch that commit by SHA with `--depth 1`. A commit fetched with `--depth 1` shows no parent in `git rev-list --parents`, so any parent check reads the `parent` lines of `git cat-file commit` instead. The GitHub REST API is used only for pull requests and releases.

Every `ls-remote`, `fetch` and `push` authenticates with the token the action receives, because a private repository refuses even reads without it:

- The token travels as `AUTHORIZATION: basic <base64 of x-access-token:<token>>`, set as `http.<server-url>/.extraheader` through the `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0` and `GIT_CONFIG_VALUE_0` environment variables of that one git command. It never appears in a command's arguments or in `.git/config`. The `<server-url>` scope comes from `GITHUB_SERVER_URL`, so git sends the header to no other host.
- Before the first git command, each action registers both the token and the encoded header value with `::add-mask::`, so a git error or trace output prints neither.
- Each action fails before its first remote command if `git config --get-regexp '^http\..*extraheader$'` finds a header. A leftover header from a checkout without `persist-credentials: false` would otherwise send two `Authorization` headers.
- REST calls go through `github_api`, which passes the token to `curl` on standard input, `printf 'Authorization: Bearer %s\n' "$token" | curl --header @- ...`, as `require-github-environment` does today.

A lookup of one branch's PR filters with `head=<owner>:<branch>`, where `<owner>` comes from `EDGEZERO__GITHUB__REPOSITORY`. GitHub ignores a `head` filter without the owner and returns every open PR. The actions also check `head.ref`, `head.repo.full_name` and `base.ref` in each returned PR, so a PR from the same branch into another base is never taken for the release's. The one lookup by prefix, in `open-release-pr` step 3, lists `pulls?state=open&base=<base-branch>&per_page=100`, follows every page, and keeps the PRs whose `head.repo.full_name` is the repository and whose `head.ref` starts with `release/v`.

### `set-workspace-version`

This is the only code that writes the version. It checks everything before it writes anything, so a failed run leaves the tree unchanged.

1. **Validate.** It rejects anything that is not a release, development or candidate version.
2. **Preflight.** It reads the current workspace version `W`, then:
   - it fails unless every member from `cargo metadata --no-deps` inherits its version: the `[package]` section of its manifest has `version.workspace = true` or `version = { workspace = true }`. A member with a literal version, even one equal to `W`, would keep it after the write. It names each member that doesn't inherit.
   - it fails unless every member reports `W`, naming each one that doesn't.
   - for a release version `X.Y.Z` with a changelog, it fails if `## [Unreleased]` is missing. If `## [X.Y.Z]` already exists, it fails unless `W` already equals `X.Y.Z`, which means a re-run. It also fails when an `[Unreleased]:` link definition exists but does not end in `/compare/<ref>...HEAD`.
3. **Write.** It rewrites the `version` line under `[workspace.package]` in the root `Cargo.toml`. It finds that line by tracking section headers line by line. A pattern that spans brackets fails on Trusted Server's manifest, where `authors = []` sits before `version` in the same section. It writes the result to a temporary file and moves it into place, because `sed -i` takes different arguments on GNU and BSD. It fails if the section or the line is missing.
4. **Check members.** Every member must now report the new version.
5. **Refresh lockfiles.** It considers every tracked `Cargo.lock` with a path entry for a member, meaning an entry with that member's name and no `source` line. If the lockfile's directory is a workspace root, it runs `cargo metadata --format-version 1` there, without `--offline`. A directory is a workspace root when the `workspace_root` that `cargo metadata --no-deps` reports there equals the directory, both resolved with `deploy-core`'s `canonical_path`. On macOS the temporary directory is a symlink, and `cargo metadata` reports the resolved path. Any other lockfile gets a warning that names it and is skipped, because Cargo never reads it.
6. **Cut the changelog** for a release version. It adds `## [X.Y.Z] - <date>` below `## [Unreleased]`. The changelog entries above it move into the new section, and `## [Unreleased]` is left empty. The date comes from `EDGEZERO__VERSION__RELEASE_DATE` when that is set, and from today's UTC date otherwise, so tests can fix it. If `## [X.Y.Z]` already exists, the preflight has already established a re-run, and the step does nothing. When the file has an `[Unreleased]: <base>/compare/<prev>...HEAD` definition, the cut rewrites it to `<base>/compare/vX.Y.Z...HEAD` and adds `[X.Y.Z]: <base>/compare/<prev>...vX.Y.Z` directly below it. Development and candidate versions leave the changelog unchanged, so the entries a candidate ships stay under `[Unreleased]` until the release.

If step 5 fails, for example on a network error, steps 3 and 4 have already written the new version. A re-run passes the preflight, because every member now reports the new version, and finishes steps 5 and 6.

Trials of steps 3 to 5, run by hand:

- **EdgeZero.** On `main` at `aecf3dbf` with `1.1.0-dev`, the member-name rule picked the same six lockfiles listed above, each one its own workspace root. The diff was the one `Cargo.toml` line plus 40 `version =` lines across those lockfiles, with no other changes. The version string does not affect which lines change, so `1.1.1-dev` gives the same diff with a different number.
- **Without `--offline`.** With an empty `CARGO_HOME`, as on a fresh CI runner, `cargo metadata --offline` failed in `examples/geo-spin-loader` (`no matching package named 'anyhow' found`). Without `--offline` it downloaded the packages and changed only the three member version lines.
- **Trusted Server.** On a clone at `c4eb9e7`, the bump changed one `Cargo.toml` line and 11 lines in the root lockfile. The codegen lockfile is not a workspace root, so the step skipped it. Maintainers regenerate that file by hand when they need it.

In EdgeZero the action must not touch any other file that says `0.1.0`. Those hold the versions of generated applications, examples and test fixtures, not EdgeZero's own. At `bdda74c1` they include:

- `crates/edgezero-cli/src/templates/root/Cargo.toml.hbs:14`
- `crates/edgezero-cli/src/templates/root/edgezero.toml.hbs:6`
- the `version = "0.1.0"` fixtures in `crates/edgezero-cli/src/config.rs`, `crates/edgezero-core/src/manifest.rs`, `crates/edgezero-cli/tests/format_json.rs`, `crates/edgezero-adapter/src/cli_support.rs` and the adapter crates' `cli` modules
- the fixture manifests under `crates/edgezero-test-harness/fixtures/`, and the ones the scripts under `.github/actions/*/tests/` write
- `examples/app-demo`, which has its own version

A repo-wide search and replace of `0.1.0` would break all of them.

### `open-release-pr`

It runs from a manually dispatched workflow, with `bump` set to `patch`, `minor` or `major` and `prerelease` set for a candidate.

1. **Read the base.** It reads the base branch's current version `B` from the remote. It fails unless `B` is a development version. A release or candidate version means the last tag, or the `Start <N> development` PR after it, is still pending, and the message names `B`.
2. **Compute the version.** It finds the newest tag `T`, computes `V` from `T` and `bump` by the rules in Versions and tags, and adds `-rc.N` when `prerelease` is `true`.
3. **Check it.** It fails unless the `X.Y.Z` part of `V` is greater than the newest release tag and the tag `v<V>` does not exist. It also fails, naming the PR, if the prefix lookup under Remote access finds an open PR from a `release/v` branch other than `release/v<V>`, so only one release or candidate is in progress at a time. A different choice for a PR that is already open is made by closing that PR first.
4. It records the SHA of `release/v<V>` on the remote, or that the branch is absent.
5. **Reuse a current PR.** A PR is current when it is open from `<owner>:release/v<V>` and its branch is one commit whose only parent is the base branch's current tip. For a current PR the run pushes nothing. It writes the PR's body again, built as in step 8 from the changelog at the branch tip, and returns the PR's URL. So if an earlier run pushed the branch and then failed to update the body, this run repairs it. A re-run computes the same `V`, because the tags it reads have not changed.
6. Otherwise it branches from the base branch's tip and runs `set-workspace-version V`. This covers a new PR, a branch left by a failed run, and an open PR whose branch no longer sits on the tip, because `main` moved or someone used **Update branch**. In that last case the cut runs again on the current `[Unreleased]`, so entries merged since the first run land in the release's section.
7. It commits as `Release v<V>`. The commit author defaults to `github-actions[bot]`, and the caller can override it with the `git-user-name` and `git-user-email` inputs.
8. It pushes the branch with `--force-with-lease=refs/heads/release/v<V>:<the SHA from step 4>`, where an empty value means the branch must still be absent. If a PR is open, it updates that PR's body and reports in the job summary that the branch was rebuilt, which replaces any commits pushed to it by hand. Otherwise it opens a PR titled `Release v<V>`. The body starts with the choice and the result, for example `minor: v1.4.0 to 1.5.0`, followed by the new changelog section for a release, or by the `[Unreleased]` section for a candidate. GitHub refuses a PR body over about 65,536 characters and release notes over about 125,000 with a 422. Those limits come from tool reports, not GitHub's documentation. EdgeZero's `[1.0.0]` section alone is 162,194 characters. So one `version-core` helper caps the PR body here and the release notes in `finish-release` at 60,000 bytes, counted with `wc -c` under `LC_ALL=C`. A longer text is cut after its last whole line that fits, followed by a blank line and one line that says the section continues in the changelog and links the changelog on `release/v<V>`. A text at or under the cap is sent unchanged, and the cut is the same for the same text, so a re-run writes the same body.
9. If the push is rejected, or GitHub answers the PR request with 422, it reads the branch, the base branch's tip and the open PR again. If the PR is now current, it finishes as in step 5. Otherwise it fails with a message that names the branch and its SHA and says to run the workflow again, and it leaves the branch as it found it. The message says whether no PR is open or the branch is not one commit on the base branch's tip, and after a 422 it includes GitHub's `message` and `errors[].message`. The next run rebuilds the branch over that commit, as step 6 does for any branch that is not current.

Maintainers check the version and squash-merge the PR. Changelog wording belongs in ordinary PRs before the release starts, because a refresh rebuilds the release branch. When `main` moves while the PR waits, a maintainer runs the workflow again with the same choice instead of using **Update branch**.

The action owns its branches: `release/v<V>` here, and `release/start-<N>` in `finish-release`. The lease covers two runs that overlap: if the other run pushed or opened the PR after step 4, this run's push is rejected and nothing is overwritten. Step 9 then accepts the other run's PR only if its branch is current. EdgeZero's workflow also serializes these runs in a concurrency group.

### `finish-release`

It runs on pushes to the base branch that change `Cargo.toml`, in a concurrency group that does not cancel runs in progress. Every step does nothing if its result already exists.

1. **Check the trigger.** `GITHUB_EVENT_NAME` must be `push`, `GITHUB_REF` must be `refs/heads/<base-branch>`, and the checked-out `HEAD` must equal `GITHUB_SHA`. Otherwise the run fails before it touches the remote.
2. **Read the versions.** It reads `V` from the checked-out tree, and the base branch's current version `B` from the remote.
   - If `B` is a release or candidate version, `v<B>` does not exist, and `B` differs from `V`, the release or candidate `B` has not finished, and this run fails with a message that names `B`. Every run makes this check, whatever its own `V`. So a retried older run, whether its tree says a development version, an earlier candidate or an earlier release, can't succeed while a newer one waits. A run that was already in progress when the PR merged can fail here too, while the run for that PR still waits in the concurrency group. That failure is expected, and a re-run after that run finishes passes. When `B` equals `V`, the run continues, and step 3 decides whether this push is the one that set `V`.
   - If `V` is a development version, there is nothing to tag, and the run stops.
3. **Tag.**
   - If `v<V>` already exists, the `Cargo.toml` at that tag must say `V`, or the run fails. A matching tag means an earlier run got this far, so the step is done.
   - If the tag is absent, the `X.Y.Z` part of `V` must be greater than the newest release tag, or the run fails. That check stops `main` at `0.1.0` today from producing a `v0.1.0` tag, and stops a candidate of a version that is already released.
   - The push must also be the one that set `V`. The action reads the push's `before` commit from `GITHUB_EVENT_PATH`, fetches it, and fails unless its workspace version differs from `V`. `before` is the base branch tip before the push, so this holds whether the PR was squashed, rebased with several commits, or merged with a merge commit. A re-run keeps the same event and passes too. Without this check, a later commit that changes `Cargo.toml` before the tagging run has tagged would get the tag. The failure message names `V` and says to re-run the run of the push that set it. A `before` of all zeros fails.
   - Then it creates a lightweight tag `v<V>` at `GITHUB_SHA` and pushes it.
4. **GitHub release.** When `create-release` is `true` and no release exists for `v<V>`, it creates one. Its notes come from the changelog at the tag's commit, fetched as `v<V>`, so a later run still uses the tagged text. For a release version, they are the section for `V`. For a candidate version, they are the `[Unreleased]` section, and the release is marked as a prerelease. Notes over the cap of `open-release-pr` step 8 end with a link to the changelog at the tag `v<V>`. If GitHub answers 422, it checks again and accepts a release that now exists. A caller whose own publisher creates releases passes an expression instead, so that exactly one of the two creates each release. Trusted Server passes `${{ vars.RELEASE_PUBLICATION_ENABLED != 'true' }}`: while publication is off, `finish-release` creates the release, and once it is on, the publisher creates it with the signed binaries ([its adoption spec][ts-adoption], decision 2).
5. **Next development version.** For a release and for a candidate alike, the next version `N` is `X.Y.(Z+1)-dev`, from the `X.Y.Z` part of `V`. It records the remote SHA of `release/start-<N>`, then reads the base branch's current `Cargo.toml` from the remote. If that no longer says `V`, or an open PR from `<owner>:release/start-<N>` exists, it does nothing. Otherwise it branches from the base branch's tip, runs `set-workspace-version <N>`, commits, pushes with the lease from `open-release-pr`, and opens a PR titled `Start <N> development`. A rejected push or a 422 leads to a second lookup by the same rule as the first: if an open PR from `<owner>:release/start-<N>` now exists, the step is done, and otherwise the run fails. A bump PR needs no currency check, because **Update branch** is safe for it (see Gotchas). The lease on the recorded SHA lets it replace a merged branch of the same name, which happens when a candidate and then its release both lead to `N`.

**Recovering a run.** With the default queue, a concurrency group keeps one pending run and cancels an older pending run when a new one arrives. A tagging run that was cancelled while it waited, or that failed, is recovered by re-running that run. Its event is still the push that set the version, so step 3 passes. Until then, every later run on the base branch, and every retried older run, fails at step 2 or 3 with a message naming the version, and `open-release-pr` refuses to start the next release or candidate. GitHub's `queue: max` would keep every pending run, but the pinned actionlint 1.7.7 rejects that key. The workflows can adopt it after an actionlint upgrade.

A re-run can't help when the tagging run was never created, when it is past GitHub's 30-day limit for re-runs, or when the action failed before the tag. A re-run uses the action code at the release commit, so a fix merged later never reaches it. When no tag `v<V>` exists, a maintainer then reverts the release commit with a PR. The revert's run finds a development version and stops. Running `open-release-pr` again with the same choice rebuilds `release/v<V>` on the new tip, replacing the merged branch under the lease, and the run of that PR's merge tags the new release commit. When `v<V>` exists, a revert would leave the base branch behind a permanent tag, and `open-release-pr` would count the next version from it. The maintainer instead creates the GitHub release by hand if it is missing, and moves the base branch to `N` with the `Start` PR or, when none is open, an ordinary PR. A `Start <N> development` PR that was closed without merging is recovered by re-running the Release run, which opens it again, or by reopening the PR.

### `verify-release-tag`

A tag-triggered job runs it as its first step. It fails when the tag is neither a release tag nor a candidate tag, or when the checked-out workspace version differs from the tag without its `v`. It cannot undo a bad tag, but it stops a release built from one. With the creation ruleset from decision 6, it is a backstop.

### EdgeZero's workflows

EdgeZero calls its actions by local path (`./.github/actions/...`), so a change to an action runs in EdgeZero's own release before any downstream project pins it.

- `.github/workflows/release-prepare.yml` runs on `workflow_dispatch` with a required `bump` input of type `choice` (`patch`, `minor`, `major`) and a `prerelease` input of type `boolean`, default `false`. It calls `open-release-pr`. Concurrency group `release-prepare`.
- `.github/workflows/release.yml` runs on pushes to `main` that change `Cargo.toml`, and calls `finish-release` with `create-release: true`. Concurrency group `release`.
- `.github/workflows/release-tag-guard.yml` runs on pushed `v*` tags and calls `verify-release-tag`.

Every concurrency group uses `cancel-in-progress: false`. The two jobs that mint the App token:

- declare `environment: release` and `if: github.ref == 'refs/heads/main'`.
- mint it with `actions/create-github-app-token`, narrowed with `permission-contents: write` and `permission-pull-requests: write`.
- install Rust from `.tool-versions` the way `test.yml` does.

### Repository settings

An org admin sets these up before the workflows merge:

- **Confirm the seven irregular tags of decision 6 are gone** before the tag rulesets go on. None was on the remote on 2026-12-23. An older clone still holds them, so nobody pushes tags from one.
- **`main` keeps no bypass actors.** The `main` ruleset has none today (see Where things stand), and the actions rely on that (see What a calling repository needs).
- **The release App.** It has contents and pull-requests write access and is installed on `IABTechLab/edgezero`.
- **The `release` environment.** Its deployment-branch policy admits only `main`. It holds the variable `RELEASE_APP_CLIENT_ID` and the secret `RELEASE_APP_PRIVATE_KEY`.
- **Tag ruleset "Release tag creation".** Target `tag`, include `refs/tags/v*`, rule `creation`, with the App as its only bypass actor.
- **Tag ruleset "Release tags are permanent".** Target `tag`, include `refs/tags/v*`, rules `update` and `deletion`, with no bypass actors.

Immutable releases stay off (decision 6).

### Trusted Server as a downstream user

Trusted Server adopts all four actions, candidates included. Its own choices are in [its adoption spec][ts-adoption], and this section cites that spec for each one rather than restating it. What stays here is what the actions require of Trusted Server. It is based on reading Trusted Server's repository, plus the version-bump trial above. Nothing else here has been tested against it.

Before `release-finish.yml` lands, Trusted Server needs:

1. **`## [Unreleased]`, holding only unreleased entries.** It exists today, above `## [1.1.0] - 2026-12-17`. `set-workspace-version` fails without it. It also holds what `v1.2.0` shipped, because that release added no `[1.2.0]` heading (see Where things stand). The first release through the actions cuts the whole section into its notes, so those entries would appear a second time unless they move under their own heading first. How Trusted Server does that is for [its adoption spec][ts-adoption].
2. **A development version on `main`.** Trusted Server's `main` says `0.1.0`, below its `v1.2.0` tag, and Dependabot updates its cargo dependencies at `/`. Once `release-finish.yml` exists, every push to `main` that changes `Cargo.toml` runs `finish-release`, and on `0.1.0` that run fails. Decision 3's rule applied to its newest tag gives the version. On 2026-12-23 that tag is `v1.2.0`, so the version is `1.2.1-dev`. [Its adoption spec][ts-adoption], read at `82a61463`, says `1.1.1-dev` because it was written before `v1.2.0`. When Trusted Server sets the version, and how it releases until its workflows land, are in that spec, decision 6 and Phase A.
3. **A `main` ruleset with no bypass actors.** Today three actors may bypass it (see Where things stand). Trusted Server removes them ([its adoption spec][ts-adoption], decision 1).
4. **Its other version strings taken from Cargo.** Its browser script hard-codes `0.1.0` as `window.tsjs.version`. Trusted Server sets it from the workspace version at build time ([its adoption spec][ts-adoption], decision 3).
5. **Its own App, `release` environment and both tag rulesets.** Today its rulesets target branches only, so its tags can still be moved or deleted. Why it gets its own App, and why the tag rulesets go on last, are in [its adoption spec][ts-adoption], decision 8 and Phase B. Immutable releases stay off in EdgeZero (decision 6). That choice doesn't carry over, because Trusted Server's publication requires them ([its adoption spec][ts-adoption], decision 2). If the fork trial settles decision 5's `workflows` question with a fix, Trusted Server's App needs the same one.
6. **One creator for each GitHub release.** `release-finish.yml` passes `create-release: ${{ vars.RELEASE_PUBLICATION_ENABLED != 'true' }}`. While publication is off, `finish-release` creates the release, or a prerelease for a candidate, from the changelog. Once publication is on, the publisher creates it with the signed binaries. The publisher refuses to run when a release or draft for the tag exists, so a release must not be created in advance ([its adoption spec][ts-adoption], decision 2).

From then on, `verify-release-tag` checks every `v` tag, and the creation ruleset refuses tags not made by its App. Integration branches get a preview build instead of tags ([its adoption spec][ts-adoption], decision 7).

Its workflows:

- `release-prepare.yml` calls `open-release-pr` with the same `bump` and `prerelease` inputs as EdgeZero's. `release-finish.yml` calls `finish-release` with the `create-release` expression from item 6 and an App token from its own `release` environment. The App token is what lets the tag push start Trusted Server's tag-triggered `release.yml`. Which EdgeZero commit they pin, and when, is in [its adoption spec][ts-adoption], decision 9.
- Its publisher's lightweight-tag requirement is met, because `finish-release` creates lightweight tags. The publisher accepts candidate tags too.
- Candidate commits are on `main`, so the `checks` job's refusal of tags on commits outside every branch should pass. The draft-creation 403 its comment describes is expected not to arise for a commit on a branch. Trusted Server's first candidate will confirm it ([its adoption spec][ts-adoption], Phase D).
- `verify-release-tag` goes in `release-build.yml`'s `checks` job, which `build` already needs. `release.yml`'s `build` job is a reusable-workflow call and can't take a step. The `checks` job also runs on `main` pushes, so the step needs an `if` that limits it to `v` tags, such as `startsWith(github.ref, 'refs/tags/v')`. It needs only `bash`, and the `checks` job sets up Node only, which is enough.
- The `phase1.test.mjs` assertion that every `uses:` line matches `actions/<name>@v<N>` must accept the EdgeZero action pins. Otherwise the action reference fails the test, and with it every release build. Trusted Server's new rule is in [its adoption spec][ts-adoption], Phase C.
- Its changelog keeps its link reference definitions. The cut maintains them.

### Versioning the actions

The actions ship inside EdgeZero's tags. Changes to their inputs or behavior go in EdgeZero's changelog under the same semver rules as the crates. A downstream project pins them by full commit SHA, which `check-action-pins.sh` accepts, or by tag. A SHA is the recommendation, because these actions receive write tokens and a SHA doesn't depend on the tag rulesets. No EdgeZero tag contains the actions until the first release through the process. A downstream project that wants them earlier pins the merge commit's SHA. A project that also depends on EdgeZero's crates should pin the actions to the full SHA of the tag its crates use, and move both pins in one PR, so both come from one EdgeZero version. Trusted Server does this ([its adoption spec][ts-adoption], decision 9).

### Token

GitHub's [workflow trigger docs](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow) say that events caused by `GITHUB_TOKEN` "will not create a new workflow run", with two exceptions. `workflow_dispatch` and `repository_dispatch` always run. `pull_request` `opened`, `synchronize` and `reopened` runs are created in an approval-required state.

So on a release PR or bump PR opened with `GITHUB_TOKEN`, the required checks wait for a maintainer to approve them before they can report and the PR can merge. hashbrown's release PR #730 was opened by `github-actions[bot]`, and a maintainer force-pushed to it twice before it merged with passing checks. A tag pushed with `GITHUB_TOKEN` starts nothing at all.

An installation token from `actions/create-github-app-token` avoids both problems. Checks start on their own, and the tag push starts tag-triggered workflows.

### Lockfile drift

Lockfile drift needs no new check. The existing `--locked` gates already fail a PR whose lockfiles disagree with the workspace version.

### `edgezero --version`

Add `version` to the `#[command(name = "edgezero", ...)]` attribute above `pub struct Args` in `crates/edgezero-cli/src/args.rs`. Clap then prints `CARGO_PKG_VERSION`. The attribute does not set `propagate_version`, so clap adds the flag to the top-level command only. `healthcheck` and `rollback` keep their own required `--version <n>`, and a test checks that `edgezero healthcheck` still parses it. Generated app CLIs declare their own top-level `Args` in `crates/edgezero-cli/src/templates/cli/src/main.rs.hbs`, so this does not make them print EdgeZero's version. A unit test asserts that the output equals `env!("CARGO_PKG_VERSION")`. It is the quickest check that a build reflects its tag.

### Documentation

Two new guide pages and four edits. Each page is written for one reader.

- **`docs/guide/versioning.md`, for people who use EdgeZero.** It lands in #585, with the alignment of decision 2, so `main` never says a `-dev` version that no page explains. It states the policy:
  - EdgeZero follows Semantic Versioning 2.0.0. Its public API, which semver covers, is the public Rust API of the workspace crates other than `edgezero-test-harness`, the `edgezero.toml` manifest format, the `edgezero` CLI's commands and flags, and the inputs and outputs of the composite actions under `.github/actions/`. A breaking change to any of them means a major release. The owner accepted this list on 2026-12-18. Raising the minimum Rust version, or a platform tool's minimum version such as Wrangler's, is at least `minor` and gets a changelog entry, as the owner chose on 2026-12-18. No manifest sets `rust-version` today, so the page names the toolchain from `.tool-versions` as the tested one.
  - What each kind of version means: `X.Y.Z` is a release, `X.Y.Z-rc.N` is a candidate for `X.Y.Z` cut from `main`, and `X.Y.Z-dev` is unreleased work on `main` after the tag for `X.Y.(Z-1)` or a candidate of it. No tag ever carries `-dev`.
  - The order, `1.4.0` < `1.4.1-dev` < `1.4.1` < `1.5.0-rc.1` < `1.5.0`, and that after a candidate of `1.5.0`, `main` says `1.5.1-dev` until the release, although `1.5.0` is not out yet.
  - How to pin: a release tag, `tag = "vX.Y.Z"`, for normal use; a candidate tag to try a release early; `rev = "<sha>"` for unreleased work. A `version` key next to `git` fails on `-dev` and candidate versions (see Gotchas), so the examples use none. Actions are pinned by full SHA with the tag in a comment.
  - Which releases get fixes: only the newest. A fix, a security fix included, ships in the next release from `main`, and when `main` already holds a breaking change, that release is a major. The owner chose on 2026-12-18 to state only this rule, so the page sets no vulnerability-reporting or deprecation policy.
  - `edgezero --version`, the changelog (`CHANGELOG.md`, Keep a Changelog) and the GitHub releases as the places to read what a version holds.
  - What vouches for a tag (decision 8): only the release App can create `v*` tags, nobody can move or delete them, and `verify-release-tag` checks each against its manifest.
  - That tags from before this policy are irregular: `v1.1.0` and older say `0.1.0`, `v1.0.1` is a patch tag that shipped breaking changes, and `v1.1.0` is a minor tag that shipped one.
- **`docs/guide/release-actions.md`, for maintainers of EdgeZero and of projects that adopt the actions.** It lands in #585, with the workflows.
  - How to cut a release: get the changelog wording right in ordinary PRs, run `release-prepare.yml`, choose `patch`, `minor` or `major` from what `[Unreleased]` lists (only fixes, any addition, any breaking change), check the version in the PR, merge it, then merge the `Start <N> development` PR.
  - How to cut a candidate: the same run with `prerelease` set.
  - What to do when `main` moves while the release PR waits: run the workflow again with the same choice, not **Update branch**.
  - How to recover a cancelled or failed tagging run, and what a wrong tag takes to fix.
  - The requirements on a calling repository from this spec, including a base branch with no bypass actors and product version strings taken from the workspace version at build time. The App and `release` environment setup, and one workflow example per action, pinned by full SHA with the tag in a comment, with the reason: the actions receive write tokens.
  - That one maintainer may release alone, and how many approvals the App's PRs need, as the fork trial found.
  - That **Update branch** is safe for a `Start <N> development` PR, which cuts no changelog.
  - Trusted Server as the worked example of those requirements, linking to its adoption spec for its own choices rather than repeating them.
  - That no tag before the first release through the process contains the actions.
- **Edits.**
  - `docs/guide/cli-reference.md` documents `edgezero --version`.
  - `docs/guide/getting-started.md:25` (`cargo install --git ... edgezero-cli`) and `docs/guide/cli-reference.md:1188` (`edgezero-cli = { git = ... }`) install `main` today. They will show `--tag vX.Y.Z` and `tag = "vX.Y.Z"`, say to use the newest release from the releases page, and link to the versioning page, so they need no edit per release.
  - `docs/guide/deploy-github-actions.md` and `docs/guide/deploy-action-adoption.md` say once, where `@<ref>` first appears, that `<ref>` is the full SHA of a release tag, and link to the versioning page.
  - `docs/.vitepress/config.mts` lists both new pages in the guide sidebar.
  - `CHANGELOG.md` gets an `[Unreleased]` entry for the actions, `edgezero --version` and the versioning page.

`npm run lint`, `npm run format` and `npm run build` in `docs/` must pass with the new pages.

### Rollout

1. This spec.
2. #585, "Part of #584", by the owner's choice on 2026-12-23. It carries this spec, the plan and the whole implementation: the shared `github_api` helper and test files in `deploy-core`, with `require-github-environment` moved onto them, then `set-workspace-version` and `version-core`. In the same PR, EdgeZero uses the new script to set `main` to the version of decision 2, `1.1.1-dev` on 2026-12-23, switches the changelog headings and splits the text into `[1.0.0]`, `[1.0.1]`, `[1.1.0]` and `[Unreleased]`, adds `edgezero --version`, adds the versioning page and the CLI reference entry, switches the getting-started and CLI reference install examples to release pins, and rewords the two contract-script messages. It also adds `open-release-pr`, `finish-release` and `verify-release-tag`, EdgeZero's three workflows, the release guide and the pin notes in the deploy guides.
3. The repository settings above, by an org admin, starting with confirming that the seven irregular tags are gone. #585 merges after the settings exist and after a trial on a fork.
4. The first release through the process. Its size follows `[Unreleased]` at that time: the actions and `edgezero --version` alone make it at least `minor`, `v1.2.0` after `v1.1.0`, and a breaking entry makes it `major`, `v2.0.0`. It is the first tag that contains the actions. #584 closes after it.

#585 sets `main` to the version of decision 2 in the same commit that adds the workflows, so the first run of `finish-release`, on #585's own merge, finds a development version and stops. The lower-bound check in `finish-release` still covers a mistake in that order.

## Gotchas

- **Unbumped window.** Between a release or candidate PR merging and its `Start <N> development` PR merging, `main` says `V` while it moves past the tag. Merge the bump PR before anything else. A run of `finish-release` on a later commit in that window finds `v<V>` and does nothing. If the tag is still missing, that run fails, as described under recovery.
- **After a candidate, `main` sorts above the coming release.** After `v1.5.0-rc.1`, `main` says `1.5.1-dev`, which semver orders above `1.5.0`. The release of `1.5.0` moves `main` from `1.5.1-dev` down to `1.5.0` for one commit, and its bump PR moves it back to `1.5.1-dev`. Nothing in the actions compares `main`'s version with the next release, so this costs nothing but the reading.
- **Stale release PR.** `main` requires a branch to be up to date before it merges. If another PR merges while a release PR waits, running the workflow again with the same choice rebuilds the release branch on the new tip and cuts the changelog again. **Update branch** would instead merge `main` into the release branch. An entry added at the end of `[Unreleased]` lands inside the release's section, and one added directly under the heading conflicts. Either way the PR body and the section's date stay as the first run wrote them. Commits pushed to the release branch by hand are replaced by a refresh, and every run writes the PR body again, replacing edits made by hand. A stale `Start <N> development` PR is different: it cuts no changelog, so **Update branch** is safe for it.
- **Choosing the size is a person's job.** `patch` is right only when `[Unreleased]` lists fixes alone. A patch release comes from `main`, so it ships everything merged since the last tag, features included, and a `patch` choice over new features breaks semver. New features need `minor`, and breaking changes need `major`. The release guide says so, the PR body shows the choice next to the changelog, and nothing checks it automatically (see Follow-ups).
- **Prerelease versions and version requirements.** A requirement like `"1.1"` does not match `1.1.1-dev` or `1.2.0-rc.1` ([Cargo book, pre-releases](https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html)). Every internal dependency is a path dependency with no version requirement, so nothing inside the repo changes. Cargo also checks a `version` key written next to `git` against the dependency's manifest. A user who writes `{ git = "...", branch = "main", version = "1.1" }` would therefore get an error on a `1.1.1-dev` `main`. That consequence is inferred from the Cargo book and not tested. Users who pin a tag or a `rev` without a `version` key are unaffected, as Trusted Server does today. The documentation shows pins without a `version` key.
- **Older irregular tags.** They are gone from the remote (decision 6). Had one survived, no lookup would read it. `ts-axum-rc-20261111` has no `v`, and the `v0.0.12-rc-*` tags don't match the candidate pattern, so neither would count when the actions find the newest tag or pick `N`. `verify-release-tag` runs only when a tag is pushed, so it would never read one.
- **`v1.0.0`, `v1.0.1` and `v1.1.0` keep saying `0.1.0`.** `verify-release-tag` runs only on new tags, so it never reads them.
- **A tag that is wrong can't be fixed in place.** The update-and-deletion ruleset has no bypass actors. Removing a bad tag takes an admin who disables that ruleset first, and the change appears in the ruleset history.

## Follow-ups

- **Pin the generator.** With the version trustworthy, `edgezero new` can write `tag = "v<CARGO_PKG_VERSION>"` into the git fallback for a release build and `branch = "main"` for a `-dev` build. A generated project would then build against the EdgeZero that scaffolded it.
- **Downstream pin updates.** When EdgeZero releases, something should open one PR per downstream project that moves its crate tags and its action SHAs to the new tag together, such as Trusted Server's eight `tag = "v1.1.0"` pins.
- **Trusted Server adoption.** Planned in [its adoption spec][ts-adoption], in Trusted Server's repository. Its workflows wait for EdgeZero's first release through the process.
- **Check the release size.** `cargo-semver-checks` against the newest release tag could refuse a `patch` or `minor` choice when the public Rust API breaks.
- **`queue: max`.** Adopt it in the release workflows once the pinned actionlint accepts it.
- **Maintenance branches.** If a release line ever needs fixes without the rest of `main`, that needs a per-line lower bound and a next-version rule for a non-default `base-branch`.
- **Publish to crates.io.** The blockers in the `Cargo.toml:21-27` comment are unchanged.

## Verification

- Action tests run with no network, against a path-only fixture workspace and a bare git remote, with `curl` faked. They reuse the existing test code: the assertion helpers move out of `deploy-core/tests/run.sh` into a file every action's tests source, and the `require-github-environment` tests switch from their inline fake `curl` to the shared one. Every clone that claims to be shallow uses a `file://` URL, because git ignores `--depth` for a plain path. The tests are registered in `.github/actions/deploy-core/tests/run.sh`, in the public-surface test and in the environment-scrub test, like the other actions.
- `set-workspace-version` with the version of decision 2 on EdgeZero, `1.1.1-dev` on 2026-12-23: `git diff --stat` lists `Cargo.toml` and the six lockfiles, and every `--locked` CI gate passes.
- Workflows, on a fork with its own test App, a `release` environment, a verbatim copy of the `main` ruleset's rules, and both tag rulesets:
  - the number of approvals `Release vX.Y.Z-rc.1` and `Start <N> development` need, opened by the App, is recorded. It is one, or the extra-approval setting comes off as decision 4 says.
  - after a release PR merges, a lightweight tag points at the squash commit on `main`.
  - the release notes match the changelog section, or, for a section over 60,000 bytes, its whole lines that fit followed by the link to the changelog at the tag.
  - the bump PR opens with `X.Y.(Z+1)-dev`, and its required checks start without an approval.
  - a candidate run opens `Release vX.Y.Z-rc.1`. After it merges, the tag points at the merge commit, a GitHub prerelease exists, and the bump PR opens with `X.Y.(Z+1)-dev`. A second candidate gets `rc.2`, and the release that follows gets `X.Y.Z`.
  - a PR merged while a release PR waits makes the release PR stale. Running the workflow again rebuilds it on the new tip, and the release's section includes the newer entries.
  - a cancelled tagging run, re-run after a later `Cargo.toml` commit, still tags the commit that set the version, and the later commit's run fails naming the version.
  - re-running each workflow after it succeeds pushes nothing and creates nothing. `open-release-pr` writes the same PR body again.
  - a hand-made `v*` tag, and an attempt to move a release tag, are both rejected.
  - a job that declares the `release` environment, run from a branch other than `main`, is rejected by the environment.
  - a release PR refreshed after `main` changed a file under `.github/workflows/`: whether GitHub accepts the App's push is recorded. A refusal stops #585 from merging, as decision 5 says.
- `edgezero --version` prints the manifest version, and `edgezero healthcheck ... --version <n>` still parses (unit tests, plus one manual run on the built binary).
- `npm run lint`, `npm run format` and `npm run build` in `docs/` pass with the new pages.
- The first release through the process closes #584.

[ts-adoption]: https://github.com/IABTechLab/trusted-server/blob/82a614632aef934cc2add01e5058f2fb6cfc85a3/docs/superpowers/specs/2026-12-19-release-versioning-adoption-design.md
