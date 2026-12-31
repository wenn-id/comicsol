# Removed components

| Component | Status | Rationale |
|---|---|---|
| CPython, Python modules, package installers, virtual environments, Pillow wheel and Python MCP server | INTENTIONALLY RETIRED | Native ZIP and embedded Skill replace package installation. Rust owns all three public transports |
| Python scripting entry points and importable engine_api | INTENTIONALLY RETIRED | The approved runtime boundary is the executable. Studio uses stdio. Third-party importers must migrate |
| Ruff, mypy, pip audit and package lock refresh | INTENTIONALLY RETIRED | No Python dependency set. Cargo locks, Clippy, RustSec and Dependabot cover the native toolchain |
| Standalone OCI | PARTIAL | Local native image and CI smoke restored. Production publication remains disabled |
| Legacy release orchestration | PARTIAL | Reusable protected draft only. Do not promote without equivalent qualification and immutable identity checks |
| Example builder, local ComfyUI executor, consistency benchmark | MISSING | Recoverable on legacy/python. Do not treat these as approved retirements |

The local draw-types header supplies independent C declarations. See
[architecture](../architecture.md). Native dependencies retain their licenses
and the package includes notices. Historical instructions are recoverable from
[the archive](https://github.com/wenn-id/comicsol/tree/legacy/python).
