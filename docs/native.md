# Native candidate qualification

Use a clean checkout of `native/rust-blood`. Run the commands below from the
repository root in Bash (or equivalent PowerShell on Windows). The upstream
[stable release policy](https://github.com/wenn-id/comicsol/blob/62fbec6d242e6aca2f2fab8a74450ad79a38e8c0/docs/releases/v2.0-stable-criteria.md)
remains authoritative.

## Test and assemble

Use the pinned tool versions in [`.github/workflows/native.yml`](../.github/workflows/native.yml)
(Rust `1.101.0`, Blood `0.0.26`). Set `COMIC_SOL_CODEC_ARCHIVES` to a directory
containing the verified archives from `requirements/locks/native-raster.cmake`
for offline builds.

```sh
set -eu
test -z "$(git ls-files '*.py' '*.pyc' '*.pyo' '*.whl')"
(cd workflow && blood test --offline)
cd rust/status
cargo fmt --check
cargo clippy --release --locked --all-targets -- -D warnings
cargo test --release --locked --no-fail-fast
cargo build --release --locked --bin comic-sol
cargo run --release --locked --example package -- ../../candidate
cargo run --release --locked --example package -- ../../repeat
cmp ../../candidate/SHA256SUMS ../../repeat/SHA256SUMS
cargo run --release --locked --example installer_smoke -- ../../candidate
export COMIC_SOL_NATIVE_TEST_EXE="$PWD/../../candidate/unpacked/comic-sol/comic-sol"
cargo test --locked --release --test lifecycle --test contracts --test pipeline --test native --test studio --test recovery_concurrency --test resume_legacy --test page_quality --test hardening_parity
```

Packaging uses Git 2.38+ with an isolated temporary object store and fixed
archive timestamp (`2000-01-01T00:00:00Z`). It generates:
- `comic-sol-<version>-<platform>.zip` (containing `comic-sol[.exe]`, `LICENSE`,
  `NOTICE.md`, and `sbom.cdx.json`)
- standalone `comic-sol-<version>-<platform>.sbom.json` (deterministic
  platform-filtered CycloneDX 1.6 with UUIDv5 `serialNumber`, `bom-ref`, SPDX
  `licenses`, `purl`, SHA-256 `hashes`, `metadata.tools`, embedded OFL-1.1
  fonts, native codecs, and `dependencies` graph)
- standalone `comic-sol-<version>-<platform>.metadata.json`
- `install.sh`, `install.ps1`, and unified `SHA256SUMS` covering every artifact

## Install, upgrade, rollback, and WSL2

See [`install.md`](install.md), [`support-matrix.md`](support-matrix.md), and
[`releases/native-rollback-runbook.md`](releases/native-rollback-runbook.md).

`installer_smoke` exercises clean install, idempotent upgrade, wrong-digest
rejection preserving the prior runtime, clean uninstall on missing parent
directories, sensitive-directory refusal, UTF-8 no-BOM markers, and repeated
uninstall using a private test fixture for `cosign`. It does **not** simulate
production signing. Live WSL2 execution remains a separate external gate until
verified on a WSL2-enabled Windows machine.

## Studio integration

Comic Sol provides two local integration surfaces without widening the 18-tool
MCP contract:

1. **`StudioEngine` (`rust/status/src/mcp.rs`)**: Rust library adapter for the
   exact 18 MCP tools (`comic_*`).
2. **`StudioGateway` (`rust/status/src/studio.rs`) and `comic-sol studio --root <abs_data_root>`**:
   full pinned local NDJSON gateway covering read-only snapshots, canonical
   state digests, atomic plan updates, handoff/raster submission (preserving
   structured `CS-HANDOFF-003` + `"result raster:"` issues), panel/page review
   publishing, page preparation, finalization, PDF/archive export, and stateless
   `raster.validate`/`raster.normalize`.

See [`studio-migration-plan.md`](studio-migration-plan.md) for the full
inventory of `wenn-id/comic-sol-studio` dependencies and the migration steps
awaiting maintainer authorization.

## Reproduce Sunlight Courier

Use a Git checkout containing upstream commit `62fbec6d242e6aca2f2fab8a74450ad79a38e8c0`
(read-only data blobs only; zero upstream Python code executed):

```sh
cargo run --release --locked --example replay -- /absolute/path/to/legacy-checkout /new/replay-directory
```

The replay re-letters, composes, checks both PNGs against the retained review
digests, validates bindings, exports a verified two-page PDF, renders the QA
report, and validates `--stage final`.

## Benchmark

Run `cargo run --release --locked --example bench -- /absolute/candidate [/absolute/reference]`:
measures startup + `init`, `status`, `validate`, `resume`, plus full synthetic
render (`normalize`, `letter`, `compose`, `page-quality`, `finalize`) timing
across fresh temporary projects.

## Release decision

Do not tag or publish from `native/rust-blood`. See
[`releases/production-readiness-checklist.md`](releases/production-readiness-checklist.md)
and [`releases/native-release-trust-chain.md`](releases/native-release-trust-chain.md)
for the complete evidence ledger and remaining external release gates.
