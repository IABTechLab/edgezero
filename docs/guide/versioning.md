# Versioning

EdgeZero follows [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html). This page
explains what a version number tells you, how to pin one, and which releases get fixes.

## What semver covers

Semver covers EdgeZero's public API:

- the public Rust API of the workspace crates, except `edgezero-test-harness`
- the `edgezero.toml` manifest format
- the commands and flags of the `edgezero` CLI
- the inputs and outputs of the composite actions under `.github/actions/`

A breaking change to any of them means a major release. A release that adds a feature is at
least a minor release, and a release that holds only fixes is a patch release.

Raising the minimum Rust version, or the minimum version of a platform tool such as Wrangler, is
at least a minor release and gets a changelog entry. No crate manifest sets `rust-version`. The
tested toolchain is the one in `.tool-versions` at the release's tag.

## Kinds of version

| Version      | Meaning                                                                              |
| ------------ | ------------------------------------------------------------------------------------ |
| `X.Y.Z`      | A release.                                                                           |
| `X.Y.Z-rc.N` | A release candidate for `X.Y.Z`, cut from `main`.                                    |
| `X.Y.Z-dev`  | Unreleased work on `main` after the tag for `X.Y.(Z-1)`, or after a candidate of it. |

Each release and candidate has a tag: `v` followed by its version, such as `v1.5.0` or
`v1.5.0-rc.1`. No tag ever carries `-dev`. Only branches do.

## Version order

Cargo and semver order versions like this:

```
1.4.0 < 1.4.1-dev < 1.4.1 < 1.5.0-rc.1 < 1.5.0
```

After a release, the development version on `main` sorts above that release and below every
release that can come next. After `1.4.0`, `main` says `1.4.1-dev`.

After a candidate of `1.5.0`, `main` says `1.5.1-dev` until `1.5.0` is released, although
`1.5.0` is not out yet. `1.5.1-dev` sorts above the coming `1.5.0`, so read the tags, not the
version on `main`, to see what has shipped.

## Pin a version

Pin a release tag for normal use:

```toml
[dependencies]
edgezero-core = { git = "https://github.com/IABTechLab/edgezero.git", tag = "vX.Y.Z" }
```

Use the newest release from the [releases page](https://github.com/IABTechLab/edgezero/releases).
To try a release early, pin its candidate tag, such as `tag = "vX.Y.Z-rc.N"`. To use work that
no release holds yet, pin a commit:

```toml
[dependencies]
edgezero-core = { git = "https://github.com/IABTechLab/edgezero.git", rev = "<sha>" }
```

Pin every EdgeZero crate in a project to the same tag or `rev`. Crates from two refs build two
copies of `edgezero-core`, whose types don't match.

Don't add a `version` key next to `git`. Cargo checks it against the version in EdgeZero's
manifest, and a requirement such as `"1.1"` does not match a development version like
`1.1.1-dev` or a candidate like `1.2.0-rc.1`.

Pin the composite actions by the full commit SHA of a release tag, with the tag in a comment:

```yaml
- uses: IABTechLab/edgezero/.github/actions/deploy-fastly@<full SHA of vX.Y.Z> # vX.Y.Z
```

## Which releases get fixes

Only the newest release. A fix, a security fix included, ships in the next release from `main`.
When `main` already holds a breaking change, that release is a major release.

## What a version holds

- `edgezero --version` prints the version of the CLI you built, such as `edgezero 1.4.1-dev` for
  a build of `main`. Builds of `v1.1.0` and older tags don't have this flag.
- [`CHANGELOG.md`](https://github.com/IABTechLab/edgezero/blob/main/CHANGELOG.md) follows
  [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Each release from `v1.0.0` on has a
  `## [X.Y.Z] - YYYY-MM-DD` section, and changes that no release holds yet are under
  `## [Unreleased]`. The changes of the `v0.0.x` tags are in the `[1.0.0]` section.
- The [GitHub releases](https://github.com/IABTechLab/edgezero/releases) page lists each release
  with its notes.

## What vouches for a tag

Release and candidate tags are lightweight, so none is signed. Three things vouch for a tag
instead:

- Only EdgeZero's release GitHub App can create `v*` tags.
- Nobody can move or delete a `v*` tag.
- `verify-release-tag` checks each new tag against the version in its manifest.

## Tags from before this policy

`v1.0.0`, `v1.0.1` and `v1.1.0` were made by hand before this policy. They stay as published, so
existing pins keep resolving to the same code, and they are irregular:

- `v1.1.0` and every older tag say `0.1.0` in their manifests.
- `v1.0.1` is a patch tag that shipped breaking changes.
- `v1.1.0` is a minor tag that shipped one.

Read the changelog before you move a pin across these tags.
