# Native Distribution Production-Readiness Checklist (`native/rust-blood`)

This checklist tracks all six qualification workstreams against the upstream
production release criteria (`main` `docs/releases/v2.0-stable-criteria.md`)
without fabricating or overclaiming any unrun check.

## 1. Feature Parity & Backward Compatibility

| Requirement | Status | Evidence |
| --- | --- | --- |
| Zero Python files or runtime dependency | **Verified** | `git ls-files '*.py' '*.pyc' '*.pyo' '*.whl'` empty (enforced in `.github/workflows/native.yml`); stripped-`PATH` tests pass |
| Project schema `1.0` non-mutating reads + `1.0 -> 1.1` transactional migration | **Verified** | `rust/status/src/manifest.rs`, `comic-sol skill migrate-schema`, `tests/resume_legacy.rs`, `tests/contracts.rs` |
| Numeric schema version ordering (`10.0 > 2.0`, `1.10 > 1.9`) | **Verified** | `tests/resume_legacy.rs::numeric_schema_version_ordering_and_diagnostics` |
| Deterministic Page QA `2.1` builder (all 7 checks + 3 subjective + tail evidence) & `2.0 -> 2.1` migration | **Verified** | `rust/status/src/page_quality.rs`, `comic-sol skill page-quality`, `tests/page_quality.rs` |
| Offline dogfood report + deterministic summary aggregation (`dogfood summary`) | **Verified** | `rust/status/src/dogfood/summary.rs`, `tests/hardening_parity.rs` |
| Legacy resume behavior (missing `blocked_*`, torn `events.jsonl`, upstream staleness short-circuit) | **Verified** | `rust/status/src/resume/stages.rs`, `tests/resume_legacy.rs` |
| Frozen 18-tool MCP contract (`comic_*`) | **Verified** | `rust/status/src/mcp.rs`, `tests/lifecycle.rs`, `tests/native.rs`, `tests/studio.rs` |
| Sunlight Courier two-page deterministic replay (Linux RAQM/HarfBuzz) | **Verified in CI** | `.github/workflows/native.yml` (`Native (linux-x86_64)` -> `example replay`) |

## 2. Production Hardening & Security

| Requirement | Status | Evidence |
| --- | --- | --- |
| Guarded crash recovery (newest-first, SHA-256 backup/staged guards, append suffix guards, `writes-resumed`, quarantine) | **Verified** | `rust/status/src/recovery.rs`, `recovery/publish.rs`, `tests/recovery_concurrency.rs` |
| Recovery before snapshot on `handoff inspect` & strict quarantine rejection on `handoff export` | **Verified** | `rust/status/src/archive.rs`, `validation/handoff/snapshot.rs`, `tests/recovery_concurrency.rs` |
| C/C++ FFI & Rust raster/font bounds + `CS-IMG-001` / `CS-FONT-001` / `CS-PROJ-002` error taxonomy | **Verified** | `native/{font,masks,codecs,archive_zip}.c`, `finalize/{native,raster,report}.rs`, `tests/hardening_parity.rs` |
| Pre-read byte limits & O(1)-RAM streaming PDF verification (up to 1 GiB) | **Verified** | `manifest.rs`, `finalize/report.rs`, `validation/terminal.rs`, `tests/contracts.rs` |
| Concurrent multi-process `ProjectLock` serialization | **Verified** | `tests/recovery_concurrency.rs::concurrent_cli_processes_serialize_cleanly_without_corruption` |
| Large-project stress test (4 pages, 12 panels, dialogue + caption + SFX, native Page QA 2.1, 4-page PDF) | **Verified** | `tests/hardening_parity.rs::large_four_page_twelve_panel_end_to_end_stress_and_performance` |
| RustSec dependency audit (`cargo audit --deny yanked`) & zero copyleft Rust crates | **Verified in CI** | `.github/workflows/native.yml` (`audit`), `examples/package.rs` license gate |
| CodeQL static analysis (C/C++, Rust, GitHub Actions — 0 unsuppressed findings) | **Verified in CI** | `.github/workflows/native.yml` (`scan`) |

## 3. Comic Sol Studio Integration

| Requirement | Status | Evidence |
| --- | --- | --- |
| Read-only audit of `wenn-id/comic-sol-studio` (`a5f3850`) | **Verified** | [`../studio-migration-plan.md`](../studio-migration-plan.md) |
| Native `StudioGateway` Rust API + `comic-sol studio --root <abs_data_root>` NDJSON boundary (read-only snapshot, atomic plan update, structured `CS-HANDOFF-003` + `"result raster:"`, review/page/finalize/export, stateless `raster.validate`/`raster.normalize`) | **Verified** | `rust/status/src/studio.rs`, `tests/studio.rs::studio_gateway_full_lifecycle_and_stdio_protocol` |
| Migration of separate `wenn-id/comic-sol-studio` repository | **External Blocker** | Requires explicit maintainer authorization to modify `wenn-id/comic-sol-studio` and run its pytest/browser E2E suite against the native binary |

## 4. Release Engineering, SBOM & Installers

| Requirement | Status | Evidence |
| --- | --- | --- |
| Platform-filtered CycloneDX 1.6 SBOM (deterministic UUIDv8 `serialNumber`, `bom-ref`, SPDX `licenses`, `purl`, SHA-256 `hashes`, `metadata.tools`, `raqm`/`fribidi-shim`, OFL-1.1 fonts, `dependencies` graph) + standalone `.sbom.json` & `.metadata.json` | **Verified** | `rust/status/examples/package.rs`, `rust/status/native/NOTICE.md`, CI `jq` validation |
| Byte-for-byte repeatable packaging (`candidate/SHA256SUMS == repeat/SHA256SUMS`) | **Verified** | Local Windows + all 3 CI platforms (`linux-x86_64`, `macos-arm64`, `windows-x86_64`) |
| Installer security hardening (`install.sh` ZIP symlink fix, clean missing-parent uninstall, rollback cleanup, `/mnt/<drive>` WSL2 warning; `install.ps1` `COMIC_SOL_INSTALL_ROOT`, pre-create reparse check, UTF-8 no-BOM, TLS preservation) | **Verified** | `installers/install.sh`, `installers/install.ps1`, `examples/installer_smoke.rs` |
| Production signing & SLSA provenance blueprint (no credentials committed, read-only branch CI) | **Verified** | `.github/workflows/release-native.yml`, `native-release-trust-chain.md`, `native-rollback-runbook.md`, `.github/dependabot.yml` |

## 5. Remaining External Blockers (Honest Accounting)

All actionable engineering blockers on `native/rust-blood` have been resolved.
The following **external** gates remain before merging to `main` and publishing
a signed production release:

1. **Live WSL2 Qualification**: Neither GitHub-hosted `windows-2025` runners nor
   an unprivileged Windows host without WSL2 installed can execute real WSL2.
   Linux CI is **not** counted as WSL2 qualification. Before marking WSL2
   supported, run clean install, filesystem boundary, locking, rendering,
   upgrade, rollback, and uninstall tests inside a real WSL2 distro on a
   WSL2-enabled Windows host (on native ext4 `$HOME/...` and verify `/mnt/`
   warning behavior).
2. **Comic Sol Studio Repository Cutover**: Applying the documented migration
   plan to `wenn-id/comic-sol-studio` requires explicit maintainer
   authorization, updating `ENGINE_COMMIT`, wiring `comic-sol studio --root`,
   resolving the transitive `Pillow` dependency, updating the 17 -> 18 MCP tool
   assertion, and running Studio's full pytest + browser E2E suite.
3. **Protected `main` Release & Signing Approval**: Merging `native/rust-blood`
   into `main`, updating the installer Cosign workflow identity pin at cutover,
   running a signed annotated-tag release through the protected
   `release-production` environment with independent reviewer approval, and
   verifying Sigstore Cosign + `gh attestation verify` on the published
   immutable release assets.
