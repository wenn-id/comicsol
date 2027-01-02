# Comic Sol agent development constitution

This file is the non-negotiable contract for any AI agent that changes code,
tests, packaging, or documentation in `wenn-id/comicsol` on the native branch and main.
It records the architectural invariants that would otherwise live only in
maintainer memory, so delegated implementation work cannot quietly violate them.

Read it before planning a change, and treat every article as a hard gate.

## Scope and precedence

- **Applies to:** agents doing repository work — the native Rust + Blood engine
  under `rust/status/`, `workflow/`, `installers/`, `templates/`, `skills/`,
  `references/`, `requirements/locks/`, CI workflows, and docs.
- **Does not apply to:** producing a comic. `skills/comic-sol/SKILL.md` governs
  that workflow and deliberately forbids the production agent from reading or
  editing engine source. When producing a comic, follow `SKILL.md`; when
  developing this repository, follow this file.
- **Zero Python in the native distribution:** `git ls-files '*.py' '*.pyc'
  '*.pyo' '*.whl'` must remain empty on `native/rust-blood`, and the compiled
  `comic-sol` binary must require no Python interpreter at runtime.
- This file **does not replace** human code review, `SECURITY.md`, `PRIVACY.md`,
  or the authoritative release gate (`docs/releases/v2.0-stable-criteria.md`).
  Where a documented policy is stricter, the stricter policy wins. Never resolve
  a conflict by relaxing either side: stop and report it.
- An article may be waived only by an explicit maintainer decision recorded in
  the pull request. An agent never waives one on its own authority.

## Article 1 — Project schemas never change silently

`rust/status/src/manifest.rs` and `rust/status/src/contract.rs` own the
compatibility gate for `project.json`; `rust/status/src/page_quality.rs` owns
the schema-2.1 page-QA record gate.

- Never change the shape or meaning of a persisted project artifact without
  bumping the version constants in `rust/status/src/contract.rs` and registering
  an explicit migration path in `rust/status/src/manifest.rs`.
- Never widen supported schema versions just to make an unsupported project
  load. A project with no registered migration path fails closed with
  `CS-PROJ-001` and numeric version diagnostics (`10.0 > 2.0`, `1.10 > 1.9`).
- Reading a project never mutates it. A manifest without `schema_version` is the
  legacy `1.0` representation and is normalized in memory only.
- A migration (`skill migrate-schema`, `skill page-quality --migrate`) runs
  inside a journaled transaction (`recovery::publish`) or not at all: it either
  publishes a complete artifact for the current version or leaves the project
  byte-for-byte unchanged.
- Every schema change ships with fixture coverage and a migration test.
- `references/schemas.md` and `templates/` document the same contract; update
  them in the same change.

## Article 2 — User projects are never deleted

Uninstall and upgrade touch product-owned files only.

- `comic-sol uninstall` and installer `--uninstall` / `-Uninstall` remove only
  the Comic Sol runtime and the `comic-sol` MCP integration entry. They must
  never delete, move, or rewrite a user project directory, a generated artifact,
  or unrelated content beneath an output root.
- `rust/status/src/clients.rs` may remove only the `comic-sol` server entry, and
  only at a verified client-config location. Surrounding configuration bytes are
  preserved; an unverified native format or location is reported as
  `unsupported` rather than guessed or rewritten.
- Uninstall is idempotent and safe to repeat (including on clean machines where
  parent install directories do not exist yet).
- Upgrade and rollback (`installers/install.sh`, `installers/install.ps1`)
  preserve existing projects and existing client configuration; every failure
  path restores the previous runtime and original bytes.
- `repair` may recreate product-owned state; it may never discard user work.
- `docs/install.md` and `docs/releases/native-rollback-runbook.md` treat project
  preservation as a release gate. Any change to install, upgrade, rollback, or
  uninstall keeps that preservation coverage green.

## Article 3 — Provider credentials and SDKs stay outside the engine

Image generation is agent-managed; the deterministic engine is provider-neutral.

- Code under `rust/status/` and `workflow/` must never embed a provider SDK,
  read a provider credential, call an image provider over the network, or embed
  an API key, endpoint, or account identifier.
- The engine accepts only local rasters produced externally (via CLI, handoff,
  or the pinned Studio `staging/` root), then validates, sanitizes, normalizes,
  retains, and records them.
- Raw provider payloads and responses are never persisted. Logs keep sanitized
  paths, hashes, categories, and state changes — never credentials or story
  content.
- A missing image capability is an actionable, resumable `BLOCKED` state, not a
  reason to add a provider integration.
- Every new Rust crate must be permissive-licensed and locked in
  `rust/status/Cargo.lock`; every C/C++ codec input must be SHA-256 pinned in
  `requirements/locks/native-raster.cmake` and documented in
  `rust/status/native/NOTICE.md`.

## Article 4 — Path containment and security invariants hold

`rust/status/src/project_fs.rs` owns the filesystem trust boundary via
`cap-primitives`. Use it; never reimplement it.

- Every project-relative path resolves through `project_fs::relative_path`,
  `project_fs::target`, `project_fs::open_dir`, and `project_fs::open_file`.
  Absolute paths, drive letters, Windows reserved names, and `..` segments are
  rejected.
- Symlinks and Windows reparse points are refused on every path component. No
  helper may be changed to follow them.
- A write never escapes the project directory, MCP never escapes its configured
  `--root`, and `StudioGateway` (`comic-sol studio --root`) never escapes its
  pinned `projects/`, `staging/`, and `project-exports/` handles. Containment is
  not authentication: stdio surfaces have no auth layer, so never assume a
  trusted remote caller.
- Source input stays bounded (`<= 200 KiB` UTF-8 `.txt`/`.md`); JSON documents
  (`<= 2 MiB`, depth 64, 4096 entries, 65,536 chars), rasters (`<= 128 MiB`
  encoded and bounded decoded pixels), and journals (`<= 64 MiB`) enforce
  pre-read size ceilings and fail closed with `CS-SEC-002`.
- Archive extraction, release checksums, installer validation, and metadata
  sanitization are security-sensitive; changing one requires a matching negative
  test.
- Path-containment symlink tests may only fail to create symlinks on
  unprivileged Windows hosts without Developer Mode; CI enforces symlink tests
  via `COMIC_SOL_REQUIRE_SYMLINK_TESTS=1` on all platforms.
- Suspected vulnerabilities follow `SECURITY.md` private reporting.

## Article 5 — Behavior changes require regression tests

- Every behavior change adds or updates a deterministic test that fails before
  the fix and passes after it. A bug fix without a reproducing test is
  incomplete.
- Never weaken a validation threshold, delete an assertion, or loosen a fixture
  to turn a failing check green.
- Never add a skip or expected-failure marker to reach green.
- Tests stay offline and provider-free.
- Shared CLI, MCP, and Studio gateway behavior gets parity coverage across
  applicable surfaces.
- A visual output change requires an actual before/after render and human visual
  inspection (e.g., Sunlight Courier replay). Deterministic runs prove mechanics
  only.

## Article 6 — Deterministic behavior and atomic writes

- Identical inputs produce identical bytes for deterministic artifacts. The
  `project.json` lifecycle fields `created_at` and `updated_at` record UTC time
  and are excluded from stage-cache identity. Serialize JSON through
  `manifest::canonical` / `manifest::compact`.
- Deterministic stages never call a model.
- Multi-file project updates publish atomically via `recovery::publish` under
  `ProjectLock`, recording SHA-256 digests of backups and staged bytes.
- Interrupted transactions recover newest-first with digest-guarded replacement
  rollback, suffix-guarded append rollback, `writes-resumed` protection, and
  non-destructive quarantine (`journal.quarantined*.json`) of unsafe journals.
- Single external outputs use `project_fs::atomic_write` /
  `project_fs::write_external` (`StagedDirectory` + `sync_all` + atomic rename +
  directory sync).
- Installer and client-config writes follow the same rule: back up, write
  atomically, verify, and roll back on failure.

## Article 7 — Resumability and public contract stability survive

- `workflow/main.blood` is the single source of truth for the six ordered resume
  stages (`planning`, `storyboard`, `generation`, `lettering`, `composition`,
  `export`) and their rewind/completion transitions, compiled offline by Blood
  at build time.
- Every interrupted run stays resumable. Editable intermediates are preserved,
  invalidation short-circuits downstream stages honestly, and a project that
  cannot safely complete stops at `BLOCKED` instead of fabricating success.
- Never fabricate an artifact, a QA record, provider capability, or a terminal
  success status.
- The public CLI JSON envelope (`ok`, `command`, `data`, `error`) is stable.
  Prefer additive fields and keep legacy fields (`data.healthy`, `data.messages`
  alongside `data.ready`).
- Human progress (`WORKING`, `BLOCKED`, `FAILED`, `COMPLETE`) goes to `stderr`
  only. With `--json`, `stdout` stays exactly one parseable JSON envelope.
- Error codes in `rust/status/src/contract.rs` are append-only public API in the
  form `CS-<NAMESPACE>-<NNN>`. Never reuse a retired identifier.
- The MCP surface is frozen at **exactly 18 `comic_*` tools**. Never add,
  rename, or remove an MCP tool without a separately reviewed contract change.
  Studio-specific operations live on `StudioGateway` / `comic-sol studio`.

## Article 8 — Full verification before claiming completion

Run the real verification gates and report actual output:

- `git ls-files '*.py' '*.pyc' '*.pyo' '*.whl'` (must be empty);
- `(cd workflow && blood test --offline)`;
- `cargo fmt --check` (from `rust/status`);
- `cargo clippy --release --locked --all-targets -- -D warnings`;
- `cargo test --release --locked --no-fail-fast`;
- `cargo build --release --locked --bin comic-sol`;
- repeatable packaging (`package` to two fresh directories and `cmp SHA256SUMS`);
- `installer_smoke` against the packaged candidate;
- Linux Sunlight Courier two-page replay (`example replay`) and benchmark
  (`example bench`) in CI;
- `cargo audit --deny yanked`, SBOM vulnerability scan, and CodeQL (0
  unsuppressed findings).

Rules:

- A command that exits zero is evidence only for what it actually covered. Never
  describe an unrun check (such as live WSL2 execution) as passing.
- Never claim work is complete while an actionable gate is failing, skipped, or
  unrun. Report external environment blockers honestly.
- Never commit credentials, provider payloads, generated projects, build
  outputs (`candidate/`, `repeat/`, `target/`), or private source material.
