# Native candidate qualification

Use a clean checkout of the candidate. Run the commands below from the repository root in Bash. They assume the default Cargo target directory. The branch CI also exercises the Windows executable and PowerShell installer. The upstream [stable release policy](https://github.com/wenn-id/comicsol/blob/62fbec6d242e6aca2f2fab8a74450ad79a38e8c0/docs/releases/v2.0-stable-criteria.md) still applies. A green native run covers only the checks listed here.

## Test and assemble

Use the tool versions in the [workflow](../.github/workflows/native.yml). Clang is needed by Blood, and the codecs additionally need the platform C and C++ compilers. The Windows Blood archive keeps the executable under bin. Keep the extracted tool directory intact. On Linux install zlib headers and FriBiDi for complex text shaping. A complete codec mirror can be supplied in COMIC_SOL_CODEC_ARCHIVES. Every archive must match the repository's SHA-256 lock.

```sh
set -eu
(cd workflow && blood test --offline)
cd rust/status
cargo fmt --check
cargo clippy --release --locked --all-targets -- -D warnings
cargo test --release --locked
cargo build --release --locked --bin comic-sol
cargo run --release --locked --example package -- ../../candidate
cargo run --release --locked --example installer_smoke -- ../../candidate
export COMIC_SOL_NATIVE_TEST_EXE="$PWD/../../candidate/unpacked/comic-sol/comic-sol"
cargo test --locked --release --test lifecycle --test contracts --test pipeline --test native
```

Packaging uses Git 2.38 or newer with an isolated temporary object store and a fixed archive timestamp. The assembler collects font, codec and Cargo dependency notices from the local build inputs and requires the original Cargo cache and CMake build tree. It refuses an existing destination. It checks the version, creates a platform ZIP, extracts it and compares every payload digest. SHA256SUMS covers both installers and the archive. The embedded CycloneDX 1.6 inventory covers Cargo.lock, including optional target dependencies, and the native archive inputs. It is not a signed provenance attestation. Keep the ZIP, checksums, CI run URL and exact Git SHA together. Discard partial output after any failure.

## Install, upgrade and rollback

Use the extracted candidate only in an isolated test root. Verify the files from the candidate directory with `sha256sum -c SHA256SUMS` or `shasum -a 256 -c SHA256SUMS`. On Windows compare `Get-FileHash -Algorithm SHA256` with each manifest entry. Local hashes detect damage. They cannot establish who produced an unsigned package.

The installer smoke test uses a private verification fixture to exercise the local install, reinstall, bad-digest rejection and repeated uninstall. It does not test a real signature. Never set COMIC_SOL_COSIGN to the test program outside that test. The POSIX and PowerShell installers retain the upstream trusted signing identity. Do not use release mode to select an unsigned build by the compatibility version.

For a future signed release, verify the manifest against the protected workflow identity and GitHub OIDC issuer using Cosign, then verify the installer and archive digests **before** running either. Use the signed release instructions for that tag. Keep the previous verified bundle and a backup of project data and client configuration. Install to a dedicated runtime directory outside every project. Run doctor against a disposable output directory and smoke-test a starter before switching clients. For rollback, stop all clients and reinstall the previous verified bundle. Use `comic-sol uninstall` for MCP configuration and `comic-sol skill-uninstall` for a managed skill. For a registered runtime use `sh install.sh --uninstall --install-root PATH` or `./install.ps1 -Uninstall -InstallRoot PATH`. Verify existing project hashes and unrelated client entries after every operation.

## Studio

Use the Cargo package at rust/status as a path dependency. A trusted local host can open `comic_sol_native_status::StudioEngine` with an absolute, host-owned root, enumerate `tools()`, and pass UTF-8 JSON bytes to `call()`. It accepts the MCP tools/call parameter object. A successful response is the structured result. A rejected operation returns a tool error. See [the integration test](../rust/status/tests/studio.rs).

```json
{"name":"comic_init","arguments":{"title":"Studio","starter":"minimal-one-page"}}
```

The host must authenticate the caller, choose an isolated root, verify ownership, enforce revision and idempotency checks and authorize each operation. Keep Studio's database, generation adapters, credential handling and browser authorization in the host. Never expose MCP directly to the network. The current FastAPI gateway uses Python modules beyond the 18 tools. It still needs a separately reviewed caller migration and end-to-end browser tests before switching production traffic.

## Reproduce Sunlight Courier

Use a Git checkout containing upstream commit 62fbec6d242e6aca2f2fab8a74450ad79a38e8c0. Only tracked sample input blobs are read. No upstream code is executed. Run after building the release binary, from rust/status.

```sh
cargo run --release --locked --example replay -- /absolute/path/to/legacy-checkout /new/replay-directory
```

The replay reconstructs ignored raw and legacy-clean copies, reletters, composes and compares both PNGs against the retained review digests. The two agent reviews in tests/sunlight apply only to those exact Linux renders. The legacy reference validator generated their geometry and bindings after visual inspection. The Rust replay checks those bindings, exports a two-page PDF, renders the report and validates the final state. Different fonts, shaping or codecs can change the raster. A mismatch requires fresh review. Never replace a digest to force acceptance. The separate one-page automated test checks mechanics using synthetic inputs.

## Benchmark

Run `cargo run --release --locked --example bench -- /absolute/candidate /absolute/reference` from rust/status. Omit the reference for a standalone timing run. The reference must implement the Comic Sol JSON CLI. Each run uses fresh temporary projects and alternates process order. After two warm-ups, the tool records ten samples per command, including process startup and disk access. A failed command or wrong resume action aborts the measurement.

Linux x86-64 development measurements on an AMD EPYC 9V74 compared the native optimized CLI against the 62fbec6 checkout launched with Python 3.12.16. The medians below are in milliseconds. Host load and launch overhead affect results.

| Operation | Native | Reference |
|---|---:|---:|
| Initialize a one-page starter | 7.57 | 207.72 |
| Read status | 2.64 | 186.49 |
| Validate storyboard | 5.43 | 180.02 |
| Resume at generation | 2.94 | 173.61 |

These timings do not measure rendering, model calls, memory use or end-to-end Studio latency.

## Release decision

Do not tag or publish this branch. Before production, reconcile the remaining legacy coverage, qualify the actual Studio caller, verify WSL2 separately, audit dependencies and native license notices, and satisfy the protected release process including CodeQL, signed provenance, platform signing requirements and maintainer approval. The branch workflow has read-only repository permissions and never publishes a release.
