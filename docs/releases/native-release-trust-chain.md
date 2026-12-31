# Native Release Trust Chain

This document defines the end-to-end cryptographic verification chain for
production releases of the native Rust + Blood `comic-sol` distribution.

## 1. Release Subject Set

Every signed native release publishes a single verified bundle containing:

- Platform archives:
  - `comic-sol-<version>-linux-x86_64.zip`
  - `comic-sol-<version>-macos-arm64.zip`
  - `comic-sol-<version>-windows-x86_64.zip`
- Per-platform CycloneDX 1.6 SBOMs (`comic-sol-<version>-<platform>.sbom.json`),
  also embedded inside each ZIP as `comic-sol/sbom.cdx.json`.
- Per-platform release metadata (`comic-sol-<version>-<platform>.metadata.json`).
- Platform installers (`install.sh`, `install.ps1`), verified byte-identical
  across all platform build jobs.
- Unified `SHA256SUMS` covering every file above in sorted ASCII order.
- Keyless Sigstore Cosign bundle `SHA256SUMS.sigstore.json` signing `SHA256SUMS`.
- GitHub SLSA build-provenance attestations bound to the exact commit SHA and
  workflow identity.

## 2. Signing & Credential Policy

- **No long-lived signing keys in source or CI**: Sigstore Cosign signs
  `SHA256SUMS` via short-lived GitHub Actions OIDC identity tokens (`id-token:
  write`) scoped exclusively to the protected `release-production` environment.
- **Branch isolation**: `.github/workflows/native.yml` runs on
  `native/rust-blood` with `permissions: contents: read` and produces unsigned
  candidate artifacts only. It never requests `id-token: write`,
  `attestations: write`, or `contents: write`.
- **Two-stage production approval**: `.github/workflows/release-native.yml`
  enforces:
  1. Signed annotated tag on protected `main` matching `COMIC_SOL_VERSION` in `rust/status/build.rs`;
  2. Zero Python files tracked in the release tree;
  3. Repeatable cross-platform builds (`cmp SHA256SUMS` across two independent
     packaging passes per platform);
  4. RustSec audit (`cargo audit --deny yanked`) and SBOM vulnerability scan;
  5. Live WSL2 qualification evidence URL;
  6. Protected `release-production` environment with required independent
     reviewers and `prevent_self_review: true`.

## 3. Verification Procedure (Before Running Any Installer)

```sh
# 1. Verify Cosign signature on SHA256SUMS against the protected workflow identity
cosign verify-blob \
  --bundle SHA256SUMS.sigstore.json \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity "https://github.com/wenn-id/comicsol/.github/workflows/release-native.yml@refs/heads/main" \
  SHA256SUMS

# 2. Verify GitHub build provenance attestation
gh attestation verify comic-sol-<version>-<platform>.zip --repo wenn-id/comicsol

# 3. Verify local SHA-256 digests for archive, SBOM, metadata, and installer
sha256sum -c SHA256SUMS
```

Both native installers require the identity above. Use a protected main
caller referencing `wenn-id/comicsol/.github/workflows/release-native.yml@refs/heads/main`.
Confirm the resulting certificate in a separately approved drill. A caller
with a different signing identity must fail verification. Keep historical
installers with their matching historical assets.

The reusable workflow ends at a draft. No production caller is enabled.
Before enabling it, implement and independently review the signed tag signal,
ruleset checks, candidate-bound evidence and immutable promotion requirements
in [stable criteria](v2.0-stable-criteria.md). Check Windows Authenticode and
macOS Developer ID/notarization requirements with the release owner.
A checksum signature alone cannot demonstrate OS signing.
