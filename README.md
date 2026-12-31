# Comic Sol • Native Rust + Blood

Comic Sol turns a story into an editable comic project. An agent supplies artwork and visual judgments. The local engine tracks revisions, normalizes panels, lays out text and pages, checks review evidence and exports a verified PDF. Projects support one to four pages.

This is an unsigned candidate. See [migration evidence](docs/migration/python-to-native.md) and [release gates](docs/releases/production-readiness-checklist.md) before upgrading.

## Quick start (build from source)

Requires Rust `1.101.0` with Cargo (`rustfmt`, `clippy`),
[Blood `0.0.26`](https://github.com/anomalyco/blood/releases/tag/v0.0.26),
Clang 16+, a C/C++ toolchain, CMake 3.22+, and on Linux zlib headers plus
optional FriBiDi (`libfribidi.so.0`) for complex text shaping. For offline
builds, supply pinned codec archives via `COMIC_SOL_CODEC_ARCHIVES` (see
[`rust/status/README.md`](rust/status/README.md)).

```sh
(cd workflow && blood test --offline)
cargo test --release --locked --manifest-path rust/status/Cargo.toml
cargo build --release --locked --manifest-path rust/status/Cargo.toml
app="$PWD/rust/status/target/release/comic-sol"
mkdir -p "$HOME/Comics"
"$app" --json doctor --output-root "$HOME/Comics"
"$app" --json init --title "First light" --starter minimal-one-page --output-root "$HOME/Comics"
```

Launch the local 18-tool MCP server with `comic-sol mcp --root /abs/path`, or
the local Studio NDJSON gateway with `comic-sol studio --root /abs/data-root`.
See [`skills/comic-sol/SKILL.md`](skills/comic-sol/SKILL.md) for the Agent Skill
workflow.

## Architecture

- **Blood ([`workflow/main.blood`](workflow/main.blood))**: defines the six
  ordered stages (`planning`, `storyboard`, `generation`, `lettering`,
  `composition`, `export`), rewind/completion transitions, invalidated
  artifacts, and agent vs. local actions. Compiled offline at build time and
  embedded into the binary; Blood never reads user projects.
- **Rust ([`rust/status/src`](rust/status/src))**: implements the CLI, frozen
  18-tool MCP server (`StudioEngine`), full Studio gateway (`StudioGateway` /
  `comic-sol studio`), schema `1.0`/`1.1` compatibility and transactional
  migration, guarded crash recovery with journal quarantine, deterministic
  schema-2.1 Page QA builder & `2.0` -> `2.1` migration, offline dogfood
  reporting & summary aggregation, handoff archives, lettering/composition, and
  verified PDF export.
- **Native C/C++ raster stack ([`rust/status/native/NOTICE.md`](rust/status/native/NOTICE.md))**:
  links FreeType 2.14.3 (FTL), libjpeg-turbo 3.2.0, Pillow 13.0.0 standalone C
  drawing routines, prefixed zlib 1.3.1, zlib-ng 2.3.3 (Windows/macOS), and
  HarfBuzz 14.5.0 + Raqm 0.11.0 (Linux). **Zero Python interpreter, CPython
  headers, wheels, or Python packages are required at runtime.**

## Documentation

- [Project layout and data flow](docs/architecture.md)
- [Sample projects](samples/README.md)
- [Migration and rollback](docs/migration/python-to-native.md)
- [Contribution checks](CONTRIBUTING.md) · [Support](SUPPORT.md)

- [Installation & uninstall guide](docs/install.md)
- [Platform support & WSL2 qualification matrix](docs/support-matrix.md)
- [Native candidate qualification & benchmarking](docs/native.md)
- [Structured error taxonomy (`CS-*`)](docs/structured-errors.md)
- [Comic Sol Studio integration](docs/studio-migration-plan.md)
- [Native release trust chain](docs/releases/native-release-trust-chain.md)
- [Native rollback & recovery runbook](docs/releases/native-rollback-runbook.md)
- [Production readiness checklist](docs/releases/production-readiness-checklist.md)
- [Agent development constitution](AGENTS.md)
- [Security policy](SECURITY.md) · [Privacy](PRIVACY.md) · [Terms](TERMS.md)

## Branch status

Qualification on main, native/rust-blood and pull requests produces unsigned candidate builds via
[`.github/workflows/native.yml`](.github/workflows/native.yml) with read-only
permissions. Production signing and release publication remain gated on merging
to protected `main` and completing the external release blockers recorded in
[`docs/releases/production-readiness-checklist.md`](docs/releases/production-readiness-checklist.md).
