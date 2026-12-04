# OPX Connect SDK release and owner setup

This document describes release infrastructure only. It does not authorize a release: do not publish or create a tag unless the repository owner explicitly approves it.

## Version and artifacts

The Rust crate and TypeScript package are both version `0.2.0`. Rust stays `publish = false` (no crates.io publication); consumers pin it to a full commit SHA using the git dependency shown in [`examples/sdk-rust/Cargo.toml`](../../examples/sdk-rust/Cargo.toml). The TypeScript package is `@atia-studios/opx-connect`, configured for `https://npm.pkg.github.com`.

Every consumer-facing Rust release reference must use the full SHA of the reviewed commit containing the SDK. Do not depend on `main`, a branch name, or a tag as a substitute: a tag is readable but remains movable unless repository settings prevent mutation. Update example/doc SHAs only after the corresponding release commit exists and has been reviewed.

## Owner setup required

Repository owners must perform these GitHub-side actions; they cannot be configured from this checkout:

1. Confirm the repository remains owned by `atia-studios`. GitHub Packages npm package scopes must match the account/organization owner; if the repository owner or package name changes, update `@atia-studios/opx-connect`, the workflow scope, examples, and docs together.
2. In repository/org Actions settings, permit `GITHUB_TOKEN` to write packages. The publishing job requests only `contents: read` and `packages: write`; it does not need a PAT or a configured secret value.
3. Ensure the package is linked to this repository and grant the repository's Actions workflow write access in the package settings. GitHub Packages defaults new packages to private; keep it private unless the owner deliberately changes visibility.
4. Add a repository ruleset for `sdk-v*` tags that prevents tag updates and deletion and restricts tag creation to release maintainers. Review the commit and version before creating the tag. GitHub does not make Git tags immutable merely because they are release tags.
5. Give intended consumer repositories/users access to the private package. For private consuming repositories, add each consumer repository to the package's access list (or grant equivalent organization access). Consumers need a GitHub credential with `read:packages` and access to this package; authorize it for organization SSO where applicable. Do not place credential values in this repository.

## CI and explicit release trigger

The normal `Verify` workflow performs TypeScript dependency installation, build and `npm pack --dry-run`; it never publishes. The release workflow only listens for a push of an `sdk-v*` tag or `workflow_dispatch`. Its publish job also requires the selected ref to be a tag, and checks that `sdk-v<package version>` matches the package manifest and that the package scope matches the GitHub repository owner. A manual dispatch on a branch is skipped. A valid release tag currently needs to be `sdk-v0.2.0`.

Before triggering a release, verify all changes, immutable-tag rules, package write access, linked repository access, version, package contents, and Rust SHA references. The release workflow checks package contents before invoking `npm publish`; that last step uses the job's `GITHUB_TOKEN`. This repository has not been given access to GitHub settings, package administration, or a permission check for the owner's org, so those setup steps remain unverified and must be completed by an owner.

## Consumer installation

Configure a consumer's npm user configuration for the package owner scope without committing credentials:

```sh
npm config set @atia-studios:registry https://npm.pkg.github.com
npm login --scope=@atia-studios --auth-type=legacy --registry=https://npm.pkg.github.com
npm install @atia-studios/opx-connect@0.2.0
```

Authenticate using an owner-approved credential that has `read:packages`; follow organization SSO policy. Avoid storing tokens in a project `.npmrc` or source control. Consumers can alternatively use their preconfigured npm auth, then install the pinned version directly.

Rust example dependency:

```toml
opx-connect-sdk = { git = "https://github.com/atia-studios/opx-tools.git", rev = "39d941d532a3b99c395f641c288ccf6d260a1b30" }
```

This full SHA is currently available from the actual remote repository and is used by the independent example consumer. After owner review of a later release commit, update consumer manifests to that reviewed full SHA. No branch or tag is used as a resolution target.
