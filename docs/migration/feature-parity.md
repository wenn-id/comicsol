# Feature parity

Baseline 62fbec6. VERIFIED applies to the named checks only. The executable
contract inventories below include switches and aliases. Positional order,
required options, choices, repeatability and help live in
[CLI](../../rust/status/src/cli-contract.json) and
[Skill](../../rust/status/src/skill-contract.json).

| Surface | Status | Evidence and limits |
|---|---|---|
| Startup, doctor, init, starters, plan binding, project files | VERIFIED | contracts, native and doctor probes on Linux. Bundled fonts, references and templates compared by ci/check-skill.sh |
| CLI output, progress, stderr, JSON, exit codes and error details | PARTIAL | Common success and error envelopes covered. For example, both reject page count 10 with CS-CLI-001, but the choice list punctuation differs |
| MCP 18 names | VERIFIED | Exact comparison with TOOL_NAMES from test_mcp_server plus session lifecycle tests |
| MCP argument schemas and wire errors | PARTIAL | Native schema inventory and root isolation covered. No complete differential transcript |
| Studio stdio, planning, snapshots and page flow | PARTIAL | [Gateway record](studio-compatibility.md). Includes failed dispatch paths |
| Character identity, quality, reference and repair strategy, SFX | PARTIAL | Skill dispatch and end-to-end generation. Original negative cases not fully mapped |
| Handoff lifecycle and portable archive | PARTIAL | Import, export, invalid paths and interrupted recovery covered. Complete legacy retry matrix remains |
| Raster normalization, lettering, page composition, export | PARTIAL | Three decoders, PNG/JPEG/WebP truncation including native JPEG scan loss, four-page fixture, two bound Sunlight pages and PDF hash |
| Typography, complex scripts and font coverage | PARTIAL | Platform shaping varies. No new multilingual human review |
| Schema migration and Page QA | VERIFIED | Nonmutating 1.0 read, journaled migration and real 2.0 fixture rebound per original fixture contract |
| Resume, cache, locking, recovery | PARTIAL | Interrupted legacy project, torn events, quarantine, stale stages, preservation and concurrent stage writers. Cross-platform qualification pending |
| Installer, skill management, client setup, repair and removal | PARTIAL | Installer fixture, configuration preservation and idempotence. Signed upgrade and WSL2 outstanding |
| Dogfood and summary | VERIFIED | Offline report and aggregation tests |
| Benchmark and release qualification | PARTIAL | Timed CLI and rendering plus package checks. Historical corpus, promotion and visual approval gates outstanding |
| Plugin | PARTIAL | Metadata, icon, source pin and synchronized files restored. Host install untested |
| ComfyUI local executor | MISSING | Jailed engine accepts external images. No equivalent workflow mapping or separate loopback executor |
| Standalone engine OCI distribution | PARTIAL | Native Linux amd64 Dockerfile, hardened Compose and CI smoke. Signed publication and qualification still outstanding |

## Product CLI
- `comic-sol` -h --help --version --json
- `comic-sol doctor` -h --help --output-root --image-capability-status --image-capability-name --supports-reference-images --supports-dimensions
- `comic-sol init` -h --help --interactive --output-root --title --source --request-json --starter --page-count --image-capability-status --image-capability-name --supports-reference-images --supports-dimensions
- `comic-sol status` -h --help
- `comic-sol validate` -h --help --stage
- `comic-sol bind-plan` -h --help
- `comic-sol resume` -h --help
- `comic-sol finalize` -h --help
- `comic-sol dogfood` -h --help
- `comic-sol dogfood report` -h --help --setup-minutes --first-project-minutes --pdf-minutes --manual-intervention --would-use-again --failed-resume-attempts --friction --cohort-alias --consent-to-share --output
- `comic-sol dogfood preview` -h --help --setup-minutes --first-project-minutes --pdf-minutes --manual-intervention --would-use-again --failed-resume-attempts --friction --cohort-alias --consent-to-share
- `comic-sol dogfood validate` -h --help
- `comic-sol dogfood summary` -h --help --report --json-output --markdown-output
- `comic-sol handoff` -h --help
- `comic-sol handoff prepare` -h --help
- `comic-sol handoff inspect` -h --help
- `comic-sol handoff export` -h --help --output
- `comic-sol handoff import` -h --help --output-root
- `comic-sol handoff accept-result` -h --help --job --attempt --executor-kind --executor-id --provider --model --used-reference-images --used-dimensions --used-localized-edit --path --approve-reference
- `comic-sol handoff record-failure` -h --help --job --attempt --executor-kind --executor-id --provider --model --used-reference-images --used-dimensions --used-localized-edit --category
- `comic-sol mcp` -h --help --root
- `comic-sol studio` -h --help --root
- `comic-sol skill-install` -h --help --target --scope --project-root
- `comic-sol skill-uninstall` -h --help --target --scope --project-root
- `comic-sol setup` -h --help --output-root --client
- `comic-sol repair` -h --help --output-root --client --dry-run
- `comic-sol uninstall` -h --help --output-root --client

## Skill CLI

- `skill transition` project_dir target --warning
- `skill resume-plan` project_dir
- `skill invalidate` project_dir stage
- `skill record-stage` project_dir stage
- `skill record-attempt` project_dir panel_id kind path
- `skill promote-attempt` project_dir panel_id path
- `skill override-panel` project_dir panel_id --reason
- `skill letter` project_dir --font --font-script
- `skill compose` project_dir --all --page
- `skill export` project_dir --output
- `skill render-report` project_dir --output
- `skill character-identity` project_dir --derive --check --panel --allow-missing-references
- `skill reference-strategy` project_dir --plan --panel --budget --json
- `skill character-quality` project_dir --context --record --method --reviewer
- `skill repair-strategy` project_dir --plan --panel --check --localized-edit --json
- `skill sfx-repair` project_dir --panel --text-id --reason
- `skill quality-sample` project_dir --mode --retained-attempt --provider --model --reference --reviewer-method --limitation
- `skill normalize-panel` project_dir --panel --source --width --height --mode
- `skill page-quality` project_dir --page --context --publish --migrate --reviewer --reviewed-at
- `skill migrate-schema` project_dir
- `skill font-coverage` --font

## MCP

- `comic_doctor` image_capability
- `comic_init` page_count, request_settings, source_text, starter, title
- `comic_bind_plan` project_id
- `comic_status` project_id
- `comic_transition` project_id, target, warning
- `comic_validate` project_id, stage
- `comic_resume_plan` project_id
- `comic_resume` project_id
- `comic_invalidate` project_id, stage
- `comic_record_stage` project_id, stage
- `comic_record_attempt` kind, panel_id, project_id, relative_path
- `comic_promote_attempt` panel_id, project_id, relative_path
- `comic_override_panel` panel_id, project_id, reason
- `comic_letter` project_id
- `comic_compose` project_id
- `comic_export` project_id
- `comic_render_report` project_id
- `comic_finalize` project_id
