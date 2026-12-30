# Comic Sol • Rust and Blood

Experimental native source distribution based on [62fbec6](https://github.com/wenn-id/comicsol/commit/62fbec6d242e6aca2f2fab8a74450ad79a38e8c0). Build and run the local comic engine without Python. This branch is a standalone distribution. Keep it separate from the upstream release branch.

## Build on Linux

Use Rust 1.101 with Cargo, [Blood 0.0.26](https://github.com/anomalyco/blood/releases/tag/v0.0.26), Clang 16+, a C/C++ toolchain, Make, CMake 3.22+ and zlib development headers. FriBiDi enables complex text shaping. Cargo and CMake fetch pinned sources on first build. For pre-fetched codec archives see [native dependencies](rust/status/README.md).

```sh
(cd workflow && blood test --offline)
cargo test --locked --manifest-path rust/status/Cargo.toml
cargo build --release --locked --manifest-path rust/status/Cargo.toml
app="$PWD/rust/status/target/release/comic-sol"
mkdir -p "$HOME/Comics"
"$app" --json doctor --output-root "$HOME/Comics"
"$app" --json init --title "First light" --starter minimal-one-page --output-root "$HOME/Comics"
```

Use the returned project ID under the output root for status, validation and resume. For MCP, launch the same executable with `mcp --root /absolute/path/to/Comics`. See [the agent workflow](skills/comic-sol/SKILL.md). An external agent supplies images and visual reviews. No model credentials belong in the engine.

## How it works

- [Blood](workflow/main.blood) defines the ordered stages, rewind and completion states, invalidated artifacts and agent vs. local actions. Cargo runs the generator offline on the build host and embeds its output in the executable. Blood never sees a user project.
- [Rust](rust/status/src) implements the CLI, 18 MCP tools, project transactions, validation, handoff, rendering orchestration and PDF export. The native schema constants, public errors and font policies live in [contract.rs](rust/status/src/contract.rs). Version 2.0.0rc6 identifies the upstream compatibility baseline.
- [Raster code](rust/status/native/NOTICE.md) still uses C/C++ libraries, including standalone drawing routines from Pillow. The local Python.h is a C type shim. No CPython headers, interpreter, wheel, extension or Python package installation is required.

## Native qualification

[Candidate workflow](.github/workflows/native.yml) builds Linux x86-64, Windows x86-64 and macOS arm64 packages. Check the run for your commit before relying on a platform. Packages are unsigned test artifacts. The [qualification guide](docs/native.md) covers verification, packaging, install safety, replaying a reviewed two-page sample, and benchmarking.

[StudioEngine](rust/status/src/mcp.rs) is the local Rust library adapter for the same tool contract. The separate Studio web application still imports the legacy engine. See [integration boundaries](docs/native.md#studio).

This branch is independent of the signed release channel. The original Python SDK, wheel, tests and release orchestration remain on [main](https://github.com/wenn-id/comicsol/tree/main). No release or migration of existing installations is implied by a successful native build.
