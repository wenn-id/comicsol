# Studio interoperability

Read-only [Studio main](https://github.com/wenn-id/comicsol-studio/tree/4f997ccfd34a745005cc278c05dc0ae3b6cc2bb5)
pins engine 407bf3aef08b34c2cb6c2fc866b8982658558de1. Studio CI builds
rust/status and stages the executable for the Docker context. Discovery
supports COMIC_SOL_BIN and PATH. Preserve the version string, stdio framing,
absolute root, health checks and serialized requests. The Rust backend owns
sessions and SQLite. No Studio files or database were migrated here.

For a reproducible native source pin use
`3e46e0b352b6a6985bf98a3d47eace9f13e6b870` after owner review, provided
the merged engine sources still match. If the owner squashes the branch,
use the reviewed main commit after confirming source equality and rerunning
the suite. The PR records the final candidate and simulated tree.

## Reproduce in a disposable Studio checkout

Set COMIC_SOL_BIN to the candidate absolute executable, CARGO_TARGET_DIR
outside the checkout, and run `cargo test --workspace --all-features --locked`.
Set STUDIO_BIN to the built comicsol-studio executable and PLAYWRIGHT_PATH
to an installed Playwright module, then run `node tests/e2e/browser_e2e.mjs`.
Use fresh data, mock providers and loopback only. The Linux suite passed
43 tests during migration including session, API, prior SQLite, handoff,
provider mocks, export, restart, fault injection and golden contracts.
Consult the PR for the exact final run and browser result.

## Gateway inventory

26 operations plus studio.meta. The engine lifecycle exercises all names.
The failure recorder is covered by invalid attempt rejection and a subsequent
state comparison. This is partial coverage of its full retry semantics.
- `studio.meta`
- `narrative.check_secret`
- `project.create`
- `project.import`
- `project.snapshot`
- `project.state_digest`
- `project.planning_input`
- `project.read_plan`
- `project.update_plan`
- `project.run_qa`
- `project.migrate_schema`
- `handoff.prepare`
- `handoff.inspect`
- `handoff.submit_raster`
- `handoff.record_failure`
- `handoff.accepted_raster`
- `handoff.committed_promotion`
- `review.panel_input`
- `review.publish_panel`
- `pages.prepare`
- `review.page_input`
- `review.publish_page`
- `review.migrate_page`
- `project.finalize`
- `project.export`
- `raster.validate`
- `raster.normalize`
