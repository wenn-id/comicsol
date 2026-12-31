# Native Platform Support & Qualification Matrix

This matrix records the exact runtime capabilities and qualification status for
the `native/rust-blood` distribution. Unqualified environments are marked
explicitly — Linux CI is **never** treated as WSL2 qualification.

| Target | Architecture | Text Shaping Backend | Native Raster Stack | CI Qualification Status |
| --- | --- | --- | --- | --- |
| Linux (`ubuntu-24.04`) | `x86_64` | **RAQM 0.11.0 + HarfBuzz 14.5.0** (with optional dynamic `libfribidi.so.0`; falls back to `basic` if absent) | FreeType 2.14.3, libjpeg-turbo 3.2.0, Pillow 13.0.0 C routines, prefixed zlib 1.3.1, system `libz.so.1` | CI coverage, see exact candidate run (tests, clippy, fmt, repeatable packaging, installer smoke, Sunlight Courier two-page replay, benchmark, RustSec, CodeQL, SBOM scan) |
| macOS (`macos-15`) | `arm64` | `basic` (FreeType kerning & metrics) | FreeType 2.14.3, libjpeg-turbo 3.2.0, Pillow 13.0.0 C routines, zlib-ng 2.3.3, prefixed zlib 1.3.1 | CI coverage, see exact candidate run (tests, clippy, fmt, repeatable packaging, installer smoke) |
| Windows (`windows-2025`) | `x86_64` | `basic` (FreeType kerning & metrics) | FreeType 2.14.3, libjpeg-turbo 3.2.0, Pillow 13.0.0 C routines, zlib-ng 2.3.3, prefixed zlib 1.3.1 | CI coverage, see exact candidate run (tests, clippy, fmt, repeatable packaging, installer smoke) |
| Linux | arm64 | Same native shaping path as Linux x86_64 | Local candidate packaging | VPS only, no production asset |
| Linux OCI | amd64 | basic | Native ZIP plus selected Ubuntu runtime libraries | CI smoke, no production release |
| Windows WSL2 | `x86_64` | Linux binary (`raqm` when `libfribidi.so.0` installed, else `basic`) | Linux binary | **External blocker — requires live WSL2 host run** (GitHub-hosted `windows-2025` runners and non-elevated local Windows hosts without WSL2 installed cannot run real WSL2; installer WSL2 edge cases and `/mnt/<drive>` warnings are implemented and unit-tested, but live WSL2 install/lock/render/upgrade/rollback/uninstall must be executed on a WSL2-enabled Windows machine before claiming WSL2 qualification) |

## Backward Compatibility Guarantees

- **Project schemas**: Reads schema `1.0` (including pre-schema manifests without
  `schema_version`) non-mutatingly and schema `1.1` natively. Explicit
  transactional migration (`comic-sol skill migrate-schema`) upgrades `1.0` ->
  `1.1`.
- **Page QA schemas**: Validates and builds schema `2.1` (7 deterministic + 3
  subjective checks); transactionally migrates unchanged schema `2.0` -> `2.1`
  (`comic-sol skill page-quality --migrate`).
- **MCP contract**: Frozen at the exact 18 `comic_*` tools.
- **Studio integration**: Local `StudioGateway` Rust API and
  `comic-sol studio --root <abs_data_root>` NDJSON boundary cover all operations
  required by `wenn-id/comicsol-studio` without widening MCP.
- **Zero Python runtime dependency**: Verified on every CI run via
  `git ls-files '*.py' '*.pyc' '*.pyo' '*.whl'` == empty and stripped-`PATH`
  integration tests.

## WSL2 procedure — NOT TESTED

Record `wsl.exe --list --verbose` showing version 2. In a disposable x86_64
distribution with the pinned tools and native dependencies, clone to ext4,
fetch the archived baseline, and run `bash ci/wsl2-smoke.sh`. Retain output
and hash the evidence directory's PDF and ZIP. The smoke signature is a
fixture. Separately verify a real signed candidate, install twice in a fresh
root with spaces, exercise a corrupt upgrade and rollback, reopen the copied
project, and uninstall twice. Compare project checksums after each operation.
Verify the /mnt/c warning with a disposable output directory. Record kernel,
distro, candidate SHA, failures and reviewer. Do not use Linux CI as evidence.
