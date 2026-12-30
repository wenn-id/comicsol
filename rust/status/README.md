# Native Comic Sol CLI (`rust/status`)

Build from this distribution with Blood `0.0.26`, Clang 16+, Rust `1.101.0`, a
matching C/C++ toolchain, and CMake 3.22+. Linux also requires system zlib
development headers and optionally FriBiDi (`libfribidi.so.0`) for complex
script shaping.

Rust owns schema versions, JSON/raster/journal resource limits, transaction
recovery, CLI/MCP/Studio gateways, validation, deterministic page QA, and PDF
export. The build compiles `workflow/main.blood` offline and embeds the Agent
Skill bundle. The resulting binary requires **no Python interpreter or extension
at runtime**.

## Commands

```sh
cargo build --release --locked --manifest-path rust/status/Cargo.toml
app="rust/status/target/release/comic-sol"

"$app" --json doctor --output-root /abs/projects
"$app" --json status PATH_TO_PROJECT
"$app" --json validate PATH_TO_PROJECT --stage all
"$app" --json resume PATH_TO_PROJECT
"$app" --json finalize PATH_TO_PROJECT
"$app" --json dogfood summary --report r1.json --report r2.json --json-output out.json --markdown-output out.md
"$app" --json skill page-quality PATH_TO_PROJECT --context --page 1
"$app" --json skill migrate-schema PATH_TO_PROJECT
"$app" mcp --root /abs/project/root
"$app" studio --root /abs/studio/data-root
```

## Capabilities & Guarantees

- **CLI + Agent Skill (`comic-sol skill`)**: full lifecycle (`init`, `status`,
  `bind-plan`, `validate`, `resume`, `finalize`), handoff (`prepare`, `inspect`,
  `export`, `import`, `accept-result`, `record-failure`), dogfood (`preview`,
  `report`, `validate`, `summary`), client config (`setup`, `repair`,
  `uninstall`), skill installation (`skill-install`, `skill-uninstall`),
  character identity & QA, reference strategy, panel normalization, repair
  strategy, SFX repair, deterministic schema-2.1 page QA builder & `2.0 -> 2.1`
  migration, and project schema `1.0 -> 1.1` migration.
- **Frozen 18-tool MCP server**: `comic-sol mcp --root <abs_root>` and Rust
  `StudioEngine`.
- **Full Studio gateway**: `comic-sol studio --root <abs_data_root>` and Rust
  `StudioGateway`, pinning `projects/`, `staging/`, and `project-exports/` via
  `cap-primitives` directory handles.
- **Guarded crash recovery**: newest-first journal replay, SHA-256 backup/staged
  guards against intervening newer work, append suffix guards, `writes-resumed`
  protection, and quarantine (`journal.quarantined*.json`) of unsafe journals.
- **Native raster backend**: FreeType 2.14.3 (FTL), libjpeg-turbo 3.2.0, Pillow
  13.0.0 standalone C drawing routines, prefixed zlib 1.3.1, zlib-ng 2.3.3
  (Windows/macOS), and HarfBuzz 14.5.0 + Raqm 0.11.0 (Linux, with optional
  dynamic `libfribidi.so.0`). `doctor` reports `raster.details.shaping` as
  `"raqm"` or `"basic"`.

For offline builds, point `COMIC_SOL_CODEC_ARCHIVES` to a directory containing
the SHA-256 verified archives listed in
[`requirements/locks/native-raster.cmake`](../../requirements/locks/native-raster.cmake).
