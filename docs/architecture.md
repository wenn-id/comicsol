# Engine architecture

The CLI, MCP session and Studio gateway share one Rust crate. Studio builds
from `rust/status`, so moving the package would break pinned builds. Only
`run_cli`, `StudioEngine` and `StudioGateway` are public entry points.

Blood emits six ordered records during the offline build. The generator checks
names, transition fields, local runner order and unique artifact ownership.
Rust embeds the resulting table in resume and uses it for invalidation.
Generation rewinds to REFERENCES_READY because reference preparation is
part of the handoff. Generation ends at QA_READY. Local stages may run only
after the corresponding bindings and reviews validate.

## Project files

Keep the whole directory together. `project.json` binds the plan in `plan/`,
source in `source/`, prompts, references and panels. Review evidence lives
in `qa/`. Rebuildable pages and PDFs live in `pages/` and `exports/`.
Keep logs and caches for interrupted work. Use `status` and `validate` on
a copy before resuming. Do not hand-edit journals.

Project-relative I/O uses pinned directory handles. Mutations use a project
lock and digest-guarded journals. A quarantined journal requires investigation
before further writes. Studio owns authentication and SQLite. The engine has
no database upgrade step.

## Raster boundary

Rust bounds inputs and owns output buffers after copying. C allocations use
the matching C release routine. The local draw-types/Python.h satisfies the
upstream header name with an opaque pointer, ptrdiff_t and C configuration
macros. It contains no interpreter API or implementation. Renaming would
require patching upstream includes. Codec archives stay hash-pinned and only
native targets enter the binary. See [notices](../rust/status/native/NOTICE.md).
