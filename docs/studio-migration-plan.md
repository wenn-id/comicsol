# Comic Sol Studio — Native Engine Migration Plan

> **Scope & authorization status:** This document inventories every legacy Python engine dependency in [`wenn-id/comic-sol-studio`](https://github.com/wenn-id/comic-sol-studio) (audited read-only at commit `a5f3850`, currently pinning `ENGINE_COMMIT=90e2725bef8bfe1d82f34d6c287e264846fed45d`) and specifies the migration to the native Rust + Blood `comic-sol` engine boundary on `native/rust-blood`. **No changes have been made to `wenn-id/comic-sol-studio`**; modifying that repository requires explicit maintainer authorization.

## 1. Current Legacy Engine Dependencies in `comic-sol-studio`

`comic-sol-studio` currently installs `comic-sol==2.0.0rc6` as a Python wheel (`pyproject.toml`) and imports internal engine modules through `comic_sol_product.cli._load_engine_module` (predating `comic_sol_product.engine_api`).

| Studio file | Legacy imports / symbols used | Native `comic-sol` replacement |
| --- | --- | --- |
| `comic_sol_web/engine_gateway.py` | 18 modules via `_load_engine_module`: `comic_sol`, `character_identity`, `character_quality`, `compose_pages`, `core_primitives`, `export_pdf`, `handoff`, `handoff_archive`, `input_limits`, `letter_panels`, `normalize_panels`, `page_quality`, `project_io`, `raster_limits`, `quality_records`, `repair_strategy`, `schema`, `validate_project` | Persistent local `comic-sol studio --root <abs_data_root>` NDJSON process (or direct Rust `StudioGateway` embedding) |
| `comic_sol_web/api/projects.py` | `handoff_archive` (`ARCHIVE_SUFFIX`, `MAX_TOTAL_COMPRESSED_BYTES`), `project_io` | `studio.meta` (`archive_suffix`, `limits.max_total_compressed_bytes`) + staging file handoff into `project.import` / `project.export` |
| `comic_sol_web/generation/service.py` | `handoff` (`attempt_id`, `validate_generation_receipt`, `validate_handoff_manifest`, `HandoffResultError`), `input_limits`, `project_io`, `raster_limits` | `handoff.inspect` (`agent_bindings`), `handoff.submit_raster` (structured `CS-HANDOFF-003` + `error.issues[]` preserving `"result raster:"`), `handoff.committed_promotion`, `studio.meta` (`limits`) |
| `comic_sol_web/generation/providers/http.py` | `PIL.Image` (image decode/convert to RGB PNG), `project_io` | `raster.validate` / `raster.normalize` over `staging/` (or explicit pinned `Pillow` in Studio `pyproject.toml` if Studio prefers in-process transcoding) |
| `comic_sol_web/generation/providers/openai.py` | `PIL.Image` (PNG decode/validation) | `raster.validate` over `staging/` (or explicit pinned `Pillow`) |
| `tools/live_web_evidence.py` | `PIL.Image`, `comic_sol_product.engine.input_limits.looks_like_secret` | `narrative.check_secret` and `raster.validate` |
| `tests/` (`test_app.py`, `test_projects.py`, `test_workflow.py`, `test_generation_queue.py`, `engine_fixtures.py`, `wp16_fixture.py`, `support.py`) | Direct imports of `comic_sol_product.engine.*` and assertion expecting 17 MCP tools | Switch test fixtures to `comic-sol studio` / `comic-sol init --starter` and update MCP tool-count expectation from 17 to 18 (`comic_bind_plan` was added to MCP) |

### Transitive `Pillow` Dependency Trap

`comic-sol-studio`'s `pyproject.toml` does **not** list `Pillow` directly — it currently inherits `Pillow` transitively from the Python `comic-sol` wheel. Removing Python `comic-sol` will break `PIL` imports in `http.py`, `openai.py`, `tools/live_web_evidence.py`, and tests unless Studio either:

1. **Recommended (zero Pillow in Studio):** routes provider raster validation and RGB PNG normalization through `raster.validate` and `raster.normalize` on `comic-sol studio`, and uses minimal pure-Python PNG fixtures in tests; **or**
2. Explicitly pins `Pillow` in Studio's `pyproject.toml` and lockfiles solely for provider HTTP transcoding.

## 2. Native Integration Boundary Implemented in `comicsol`

`comicsol` (`native/rust-blood`) now provides two complementary boundaries without adding any tool to the frozen 18-tool MCP surface:

1. **MCP boundary (`StudioEngine` / `comic-sol mcp --root <abs_root>`)**: unchanged 18 `comic_*` tools for MCP clients and minimal adapters.
2. **Full Studio boundary (`StudioGateway` / `comic-sol studio --root <abs_data_root>`)**: line-delimited JSON stdio transport (`<= 2 MiB` per frame) pinning `projects/`, `staging/`, and `project-exports/` via `cap-primitives` directory handles so multi-megabyte rasters, archives, and PDFs stay on disk inside the pinned root without crossing the 2 MiB JSON frame limit.

### Operation Mapping (`EngineGateway` -> `comic-sol studio`)

| `EngineGateway` method | Native `comic-sol studio` operation | Key invariants preserved |
| --- | --- | --- |
| Constants / limits / schema versions | `studio.meta` | Exact limits, `archive_suffix`, `panel_check_ids`, `page_check_ids`, `subjective_page_check_ids`, `starter_names` |
| `create_project` | `project.create` | Creates inside `projects/<container>/<engine_id>`, returns `storage_name`, `snapshot`, `engine_state` |
| `import_project` | `project.import` | Imports `.comic-sol-handoff` from `staging/` via verified no-clobber extraction |
| `snapshot` | `project.snapshot` | **Strictly read-only**: never creates `.comic-sol.lock` and never mutates project files |
| `_engine_state` / `_recover_revisions` | `project.state_digest` | Acquires `ProjectLock`, runs guarded journal recovery, computes canonical SHA-256 excluding `.comic-sol.lock` and `logs/transactions/**` |
| `planning_input` | `project.planning_input` | Reads bounded `source/input.txt` (`<= 200 KiB`) and `source/request.json` under read lock |
| `read_plan` | `project.read_plan` | Recovers + returns all 4 canonical plan JSON strings + `engine_state` |
| `update_plan` | `project.update_plan` | Validates all 4 docs + identity pack; atomic first-plan with prompts **or** single-transaction `invalidate("planning")` + edit |
| `run_qa` | `project.run_qa` | Runs full `validation::inspect_locked` |
| `prepare_generation` | `handoff.prepare` | Runs `handoff prepare` + returns ready job briefs with prompts, reference digests, dimensions, and agent bindings |
| `_bind_agent_requests` | `handoff.inspect` | Returns `inspection` + `agent_bindings.{locked_scope_sha256, jobs}` |
| `submit_raster` | `handoff.submit_raster` | Reads opaque PNG from `staging/`, runs `accept-result` + panel `promote`, returns structured `CS-HANDOFF-003` with `error.issues[]` preserving `"result raster:"` prefix |
| Failure recording | `handoff.record_failure` | Records canonical failure receipt and updates counters |
| `accepted_raster` | `handoff.accepted_raster` | Verifies receipt digest + `panels/raw/<id>.png` + raster sanitization, writes verified PNG to `staging/` |
| `_committed_promotion` | `handoff.committed_promotion` | Proves canonical receipt & retained bytes match `expected_checksum` |
| `panel_review_input` | `review.panel_input` | Returns character consistency context, panel metadata, adjacent panels, generated SFX, `raw_sha256`, optional staged copy |
| `publish_panel_review` | `review.publish_panel` | Validates 7 checks + character traits + defect regions, preflights `exact` normalization, atomically publishes clean PNG + normalization + panel QA + warnings; writes repair plan & invalidates on failure, or auto-transitions + `record_stage("generation")` when all panels pass |
| `prepare_pages` | `pages.prepare` | Checks panel QA + resume plan; selectively letters, composes, records stages, transitions to `COMPOSED` |
| `page_review_input` | `review.page_input` | Returns deterministic checks, bindings, dialogue targets, optional staged page PNG |
| `publish_page_review` | `review.publish_page` | Builds & publishes schema-2.1 page QA (7 deterministic + 3 subjective checks) and propagates warnings transactionally |
| Page QA 2.0 -> 2.1 migration | `review.migrate_page` | Transactionally migrates unchanged schema-2.0 records to 2.1 |
| Project schema 1.0 -> 1.1 migration | `project.migrate_schema` | Transactionally migrates schema-1.0 manifests to 1.1 |
| `finalize` | `project.finalize` | Verifies panel & page QA, runs native PDF export + QA report + `final` validation |
| `export` | `project.export` | Guarded PDF export and/or non-clobber `.comic-sol-handoff` export into `project-exports/<dir>/` |
| Provider raster decode/convert | `raster.validate`, `raster.normalize` | Bounded decode + RGB PNG normalization via `staging/` (eliminates Studio's Pillow dependency) |
| `looks_like_secret` | `narrative.check_secret` | Canonical secret scanner |

## 3. Step-by-Step Migration Plan for `wenn-id/comic-sol-studio` (Pending Authorization)

1. **Provision native `comic-sol` binary in Studio CI & runtime**:
   - Update `ENGINE_COMMIT` to the approved native `comicsol` release/commit and remove `"comic-sol==2.0.0rc6"` from `pyproject.toml`.
   - Resolve the `comic-sol` binary via `COMIC_SOL_BIN` (with fail-closed `--version` check at `EngineGateway.open()`).
2. **Add a thin Python subprocess client (`comic_sol_web/native_client.py`)**:
   - Spawns `comic-sol studio --root <data_root>` with `stdin=PIPE, stdout=PIPE`, thread-locked NDJSON request/response framing, bounded line reading (`<= 2 MiB`), automatic clean restart on EOF, and structured translation of `CS-HANDOFF-003` (`error.issues`) -> `HandoffResultError` so `GenerationService._is_raster_validation_error` keeps working unchanged.
3. **Replace `_load_engine_module` calls**:
   - `comic_sol_web/engine_gateway.py`: keep SQLite `web_projects`, `web_project_creations`, owner checks, and revision reconciliation in Python; delegate every project filesystem operation to `native_client` (`project.*`, `handoff.*`, `review.*`, `pages.prepare`).
   - `comic_sol_web/api/projects.py`: read `archive_suffix` and `max_total_compressed_bytes` from `studio.meta`.
   - `comic_sol_web/generation/service.py`: replace `_handoff`, `_project_io`, `_raster_limits`, `_input_limits` with `handoff.inspect`, `handoff.committed_promotion`, and `studio.meta`.
   - `comic_sol_web/generation/providers/{http,openai}.py` and `tools/live_web_evidence.py`: switch to `raster.validate`/`raster.normalize` and `narrative.check_secret` (or pin `Pillow` explicitly if preferred).
4. **Update Studio tests & CI (`.github/workflows/tests.yml`)**:
   - Remove `tests/test_app.py` assertions that `comic_sol_product.engine.comic_sol` is importable as a Python package; replace with native binary boundary assertions.
   - Update MCP tool-count tests for the 18-tool contract (including `comic_bind_plan`).
   - Run full Studio pytest, ruff, mypy, and E2E security suites against the compiled native `comic-sol` binary.
5. **Cutover verification**:
   - Verify an existing Studio SQLite database + `projects/` directory created by Python `comic-sol 2.0.0rc6` opens, snapshots, edits, reviews, and exports cleanly under native `comic-sol studio` with zero schema loss.
