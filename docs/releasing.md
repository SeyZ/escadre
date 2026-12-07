# Releasing

A release contains five public npm packages and four standalone binary archives. The 11 built-in providers are part of every binary; their `@escadre/*` identifiers do not require separate npm installations.

| Package | Contents |
| --- | --- |
| `escadre` | Node.js launcher, JSON schema, and README |
| `@seyz/escadre-darwin-arm64` | macOS Apple Silicon binary |
| `@seyz/escadre-darwin-x64` | macOS Intel binary |
| `@seyz/escadre-linux-arm64` | Static Linux ARM64 binary |
| `@seyz/escadre-linux-x64` | Static Linux x86-64 binary |

## Prepare a version

Update the workspace version in `Cargo.toml`, all five npm package versions, and the launcher's four exact optional dependency versions. Update `Cargo.lock` with Cargo, and update the pinned version in the installation guide and GitHub Actions example.

```bash
node scripts/release.mjs check
```

The check rejects mismatched versions, missing platform dependencies, and prerelease versions. Commit the release to `main`.

## Build without publishing

```bash
gh workflow run release.yml --ref main
```

The workflow runs the complete CI suite and builds on native macOS and Linux runners for both architectures. Linux uses musl. Each runner installs its packed npm artifacts with install scripts disabled and runs the CLI.

The `release` artifact contains the five npm tarballs, four standalone archives, and `SHA256SUMS`. The package verifier checks names, versions, dependencies, and the exact file list before uploading it.

## First publication

The npm account must own `escadre` and have publish access to the four `@seyz` packages. For the first release, sign in locally and download the completed workflow's `release` artifact:

```bash
npm login
gh run download <run-id> --name release --dir dist
node scripts/release.mjs verify dist
node scripts/release.mjs publish dist
```

Use the same checkout that produced the artifacts. Complete npm's authentication prompts when requested. Publication checks all existing versions before writing, publishes the native packages first, and waits for their registry metadata before publishing the launcher.

After publication, verify a fresh installation on every supported platform:

```bash
gh workflow run verify-release.yml --ref main -f version=0.1.0
```

Once it passes, create the GitHub release at the tested commit and attach the release artifacts:

```bash
gh release create v0.1.0 dist/* --target <tested-commit> --title "Escadre 0.1.0" --generate-notes
```

## Configure trusted publishing

For each of the five packages, add an npm trusted publisher with:

| Setting | Value |
| --- | --- |
| Provider | GitHub Actions |
| Organization or user | `SeyZ` |
| Repository | `escadre` |
| Workflow filename | `release.yml` |
| Environment | `npm` |
| Allowed action | `npm publish` |

Create the GitHub environment `npm` and limit its deployment branch to `main`. The publish job uses Node.js 24 and npm's OIDC authentication, with no npm token stored in the repository. A public repository allows npm to attach provenance to these automated publications.

See npm's [trusted publishing documentation](https://docs.npmjs.com/trusted-publishers).

## Publish subsequent releases

```bash
gh workflow run release.yml --ref main -f publish=true
```

The workflow publishes only from `main`, after all builds and tests pass. It installs the published npm version on all four platforms before creating the GitHub release.

If publication stops halfway through, retry with the **same tarballs**. Existing versions are skipped only when their npm integrity matches the artifact exactly. A version published with different contents stops the release; it is never overwritten.

Keep the completed workflow's artifacts until the GitHub release is created. Do not rebuild an interrupted release and assume the resulting bytes are identical.
