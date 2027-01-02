# Test parity by legacy module

Inventory of static test definitions at 62fbec6. Counts exclude helpers and
parameter expansion. Each row identifies the nearest regression suite under
rust/status/tests or a named gate. PARTIAL means the mapping is by risk area
and individual assertions still need comparison. No percentage is inferred.

| Legacy module | Definitions | Status | Native evidence or gap |
|---|---:|---|---|
| test_agent_constitution | 16 | PARTIAL | Documentation review and replay. Human approval outstanding |
| test_benchmark | 53 | PARTIAL | bench, hardening_parity. Corpus scoring and summary decisions outstanding |
| test_benchmark_corpus | 17 | PARTIAL | bench, hardening_parity. Corpus scoring and summary decisions outstanding |
| test_benchmark_summary | 42 | PARTIAL | bench, hardening_parity. Corpus scoring and summary decisions outstanding |
| test_build_portable | 6 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_character_identity | 37 | PARTIAL | contracts, studio, pipeline. Dedicated negative cases outstanding |
| test_character_quality | 27 | PARTIAL | contracts, studio, pipeline. Dedicated negative cases outstanding |
| test_check_coverage | 3 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_clean_install | 29 | PARTIAL | installer_smoke, lifecycle |
| test_cli_command_spec | 5 | PARTIAL | contracts, native, hardening_parity |
| test_client_setup | 75 | PARTIAL | lifecycle |
| test_comfyui_executor | 31 | MISSING | Separate integration or packaging surface has no full native equivalent |
| test_command_service | 20 | PARTIAL | native, lifecycle, studio |
| test_compose | 1 | PARTIAL | pipeline, hardening_parity, replay |
| test_composition | 19 | PARTIAL | pipeline, hardening_parity, replay |
| test_concurrency | 20 | PARTIAL | recovery_concurrency, native, studio |
| test_consistency_benchmark | 36 | PARTIAL | bench, hardening_parity. Corpus scoring and summary decisions outstanding |
| test_container_contract | 21 | PARTIAL | ci/container.sh and Linux Actions. Image promotion and attestation outstanding |
| test_core_primitives | 18 | PARTIAL | resume_legacy, contracts, workflow_matches_portable_contract |
| test_dependency_maintenance | 4 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_distribution | 38 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_doctor_diagnostics | 14 | PARTIAL | contracts, native, hardening_parity |
| test_documented_cli_commands | 1 | PARTIAL | contracts, native, hardening_parity |
| test_dogfood_docs | 28 | PARTIAL | hardening_parity |
| test_dogfood_report | 22 | PARTIAL | hardening_parity |
| test_dogfood_summary | 15 | PARTIAL | hardening_parity |
| test_engine_api_contract | 3 | PARTIAL | native, lifecycle, studio |
| test_errors | 18 | PARTIAL | manifest unit tests, contracts, studio, hardening_parity |
| test_examples | 12 | PARTIAL | Documentation review and replay. Human approval outstanding |
| test_export_pdf | 12 | PARTIAL | pipeline, hardening_parity, replay |
| test_finalization | 20 | PARTIAL | pipeline, hardening_parity, replay |
| test_font_coverage | 30 | PARTIAL | pipeline, hardening_parity, replay |
| test_golden_pipeline | 2 | PARTIAL | pipeline, hardening_parity, replay |
| test_handoff_archive | 65 | PARTIAL | recovery_concurrency, native, studio |
| test_handoff_contracts | 28 | PARTIAL | recovery_concurrency, native, studio |
| test_handoff_lifecycle | 59 | PARTIAL | recovery_concurrency, native, studio |
| test_input_limits | 51 | PARTIAL | manifest unit tests, contracts, studio, hardening_parity |
| test_installers | 43 | PARTIAL | installer_smoke, lifecycle |
| test_isolated_discovery | 2 | PARTIAL | installer_smoke, lifecycle |
| test_layouts | 6 | PARTIAL | pipeline, hardening_parity, replay |
| test_lettering | 64 | PARTIAL | pipeline, hardening_parity, replay |
| test_lifecycle_failures | 8 | PARTIAL | recovery_concurrency, native, studio |
| test_live_visual_evidence | 9 | PARTIAL | Documentation review and replay. Human approval outstanding |
| test_lock_provenance | 10 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_manifest | 45 | PARTIAL | resume_legacy, contracts, workflow_matches_portable_contract |
| test_mcp_server | 37 | PARTIAL | native, lifecycle, studio |
| test_normalization | 20 | PARTIAL | pipeline, hardening_parity, replay |
| test_page_qa_migration | 15 | PARTIAL | page_quality, pipeline |
| test_page_quality | 57 | PARTIAL | page_quality, pipeline |
| test_pdf_quality | 9 | PARTIAL | pipeline, hardening_parity, replay |
| test_plan_binding | 5 | PARTIAL | contracts, studio, pipeline. Dedicated negative cases outstanding |
| test_plugin_bundle | 13 | PARTIAL | ci/check-skill.sh compares icons, templates, references and fonts. Host installation untested |
| test_product_cli | 60 | PARTIAL | contracts, native, hardening_parity |
| test_project_io | 105 | PARTIAL | recovery_concurrency, native, studio |
| test_quality_gates | 6 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_quality_matrix | 12 | PARTIAL | page_quality, pipeline |
| test_recovery_before_snapshot | 18 | PARTIAL | recovery_concurrency, native, studio |
| test_reference_strategy | 42 | PARTIAL | contracts, studio, pipeline. Dedicated negative cases outstanding |
| test_release_artifact_inventory | 9 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_release_docs | 45 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_release_identity | 24 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_release_qualification | 37 | PARTIAL | package, native.yml and release-native.yml. Promotion drill and coverage policy outstanding |
| test_repair_strategy | 75 | PARTIAL | contracts, studio, pipeline. Dedicated negative cases outstanding |
| test_report | 20 | PARTIAL | contracts, native, hardening_parity |
| test_resume | 111 | PARTIAL | resume_legacy, contracts, workflow_matches_portable_contract |
| test_ruff_baseline | 12 | INTENTIONALLY RETIRED | Interpreter layout, import namespace or Ruff are specific to removed source. Native gate and Clippy replace them. |
| test_sample_assets | 13 | PARTIAL | Documentation review and replay. Human approval outstanding |
| test_schema_version_ordering | 10 | PARTIAL | resume_legacy, contracts, workflow_matches_portable_contract |
| test_sfx_verification | 51 | PARTIAL | contracts, studio, pipeline. Dedicated negative cases outstanding |
| test_showcase_contract | 19 | PARTIAL | Documentation review and replay. Human approval outstanding |
| test_skill_install | 45 | PARTIAL | lifecycle |
| test_source_engine_namespace | 2 | INTENTIONALLY RETIRED | Interpreter layout, import namespace or Ruff are specific to removed source. Native gate and Clippy replace them. |
| test_stage_registry | 4 | PARTIAL | resume_legacy, contracts, workflow_matches_portable_contract |
| test_standalone_python | 12 | INTENTIONALLY RETIRED | Interpreter layout, import namespace or Ruff are specific to removed source. Native gate and Clippy replace them. |
| test_starter_templates | 8 | PARTIAL | contracts, native, hardening_parity |
| test_stdout_encoding | 2 | PARTIAL | contracts, native, hardening_parity |
| test_typography | 36 | PARTIAL | pipeline, hardening_parity, replay |
| test_user_docs | 66 | PARTIAL | Documentation review and replay. Human approval outstanding |
| test_validation | 99 | PARTIAL | contracts, studio, pipeline. Dedicated negative cases outstanding |
