mod common;
#[path = "common/fixture.rs"]
mod fixture;
use common::{Sandbox, read};
use serde_json::{Value, json};
use std::fs;

fn canonical_bytes(value: &Value) -> Vec<u8> {
    let mut out = serde_json::to_vec_pretty(value).unwrap();
    out.push(b'\n');
    out
}

#[test]
fn legacy_schema_1_0_non_mutating_reads_and_transactional_migration() {
    let s = Sandbox::new("legacy-migration");
    let init = s.ok(&[
        "init",
        "--output-root",
        s.0.to_str().unwrap(),
        "--title",
        "Legacy One",
        "--starter",
        "minimal-one-page",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();

    // Downgrade project.json to legacy 1.0 shape (no schema_version, no handoff).
    let mut legacy = read(dir.join("project.json"));
    let obj = legacy.as_object_mut().unwrap();
    obj.remove("schema_version");
    obj.remove("handoff");
    let legacy_bytes = canonical_bytes(&legacy);
    fs::write(dir.join("project.json"), &legacy_bytes).unwrap();

    // 1. Non-mutating reads: status & validate normalize 1.0 in memory without rewriting disk.
    let status = s.ok(&["status", p]);
    assert_eq!(status["schema_version"], "1.0");
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), legacy_bytes);
    assert_eq!(s.ok(&["validate", p, "--stage", "storyboard"]), json!([]));
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), legacy_bytes);

    // 2. Reject invalid legacy 1.0 with pre-existing handoff object without mutating disk.
    let mut malformed = legacy.clone();
    malformed["schema_version"] = json!("1.0");
    malformed["handoff"] =
        json!({"contract_version": "1.0", "locked_scope_sha256": null, "manifest_path": null});
    let malformed_bytes = canonical_bytes(&malformed);
    fs::write(dir.join("project.json"), &malformed_bytes).unwrap();
    let bad = s.invoke(&["skill", "migrate-schema", p], None, false);
    assert_eq!(bad["error"]["code"], "CS-PROJ-001");
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), malformed_bytes);

    // 3. Restore clean 1.0 and migrate transactionally to 1.1.
    fs::write(dir.join("project.json"), &legacy_bytes).unwrap();
    let migrated = s.ok(&["skill", "migrate-schema", p]);
    assert_eq!(migrated["migrated"], true);
    assert_eq!(migrated["schema_version"], "1.1");
    let on_disk = read(dir.join("project.json"));
    assert_eq!(on_disk["schema_version"], "1.1");
    assert_eq!(
        on_disk["handoff"],
        json!({"contract_version": "1.0", "locked_scope_sha256": null, "manifest_path": null})
    );
    assert_eq!(s.ok(&["validate", p, "--stage", "storyboard"]), json!([]));

    // 4. Second migration call is an idempotent no-op.
    let second = s.ok(&["skill", "migrate-schema", p]);
    assert_eq!(second["migrated"], false);
    assert_eq!(second["schema_version"], "1.1");
}

#[test]
fn numeric_schema_version_ordering_and_diagnostics() {
    let s = Sandbox::new("schema-ordering");
    let p = s.0.to_str().unwrap();
    let manifest_path = s.0.join("project.json");

    for (ver, expected_phrase) in [
        ("10.0", "upgrade Comic Sol"),
        ("1.10", "upgrade Comic Sol"),
        ("2.0", "upgrade Comic Sol"),
        ("0.9", "requires at least 1.0"),
        ("1.01", "invalid version format"),
    ] {
        let doc = json!({"schema_version": ver, "status": "INIT"});
        let bytes = canonical_bytes(&doc);
        fs::write(&manifest_path, &bytes).unwrap();
        let res = s.invoke(&["status", p], None, false);
        assert_eq!(res["error"]["code"], "CS-PROJ-001");
        let detail = res["error"]["detail"].as_str().unwrap();
        assert!(
            detail.contains(expected_phrase),
            "version {ver} detail {detail:?} did not mention {expected_phrase:?}"
        );
        assert_eq!(fs::read(&manifest_path).unwrap(), bytes);
    }
}

#[test]
fn legacy_blocked_resume_repairs_torn_events_and_is_idempotent() {
    let s = Sandbox::new("legacy-resume");
    let init = s.ok(&[
        "init",
        "--output-root",
        s.0.to_str().unwrap(),
        "--title",
        "Interrupted Legacy",
        "--starter",
        "dialogue-two-page",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();

    // Simulate legacy blocked schema-1.0 project missing blocked_from / blocked_reason + torn events line.
    let mut state = read(dir.join("project.json"));
    state.as_object_mut().unwrap().remove("schema_version");
    state.as_object_mut().unwrap().remove("handoff");
    state["status"] = json!("BLOCKED");
    state["warnings"] = json!(["interrupted mid-run"]);
    fs::write(dir.join("project.json"), canonical_bytes(&state)).unwrap();

    let events_path = dir.join("logs/events.jsonl");
    let mut raw_events = fs::read(&events_path).unwrap();
    raw_events.extend_from_slice(b"{\"event\":\"torn.partial\"");
    fs::write(&events_path, &raw_events).unwrap();

    let first = s.ok(&["resume", p]);
    assert_eq!(first["preserved"], json!(["planning", "storyboard"]));
    assert_eq!(first["next_action"]["agent_required"], "generation");
    let repaired = read(dir.join("project.json"));
    assert_eq!(repaired["status"], "STORYBOARDED");
    assert_eq!(repaired["blocked_from"], Value::Null);
    assert_eq!(repaired["blocked_reason"], Value::Null);

    // Every line in events.jsonl must now be valid JSON.
    let events_text = fs::read_to_string(&events_path).unwrap();
    for line in events_text.lines().filter(|l| !l.is_empty()) {
        let parsed: Value = serde_json::from_str(line).unwrap();
        assert!(parsed.is_object());
    }

    // Second resume is idempotent.
    let second = s.ok(&["resume", p]);
    assert_eq!(second["preserved"], json!(["planning", "storyboard"]));
    assert_eq!(second["next_action"]["agent_required"], "generation");
}

#[test]
fn upstream_staleness_short_circuits_preserved_stage_count() {
    let s = Sandbox::new("stale-short-circuit");
    let init = s.ok(&[
        "init",
        "--output-root",
        s.0.to_str().unwrap(),
        "--title",
        "Stale Upstream",
        "--starter",
        "minimal-one-page",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();

    // Corrupt planning stage cache key while leaving storyboard stage cache untouched.
    let cache_path = dir.join("logs/stage-cache.json");
    let mut cache = read(&cache_path);
    cache["stages"]["planning"]["key"] = json!("0".repeat(64));
    fs::write(&cache_path, canonical_bytes(&cache)).unwrap();

    let resumed = s.ok(&["resume", p]);
    assert_eq!(resumed["preserved"], json!([]));
    assert_eq!(resumed["next_action"]["agent_required"], "planning");
}

#[test]
fn image_capability_unavailable_block_preserves_handoff_state() {
    let s = Sandbox::new("cap-block");
    let init = s.ok(&[
        "init",
        "--output-root",
        s.0.to_str().unwrap(),
        "--title",
        "Cap Block",
        "--starter",
        "minimal-one-page",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();

    fs::write(dir.join("prompts/references/ilya.txt"), "Ilya ref.").unwrap();
    fs::write(dir.join("prompts/panels/p01-01.txt"), "Panel one.").unwrap();
    s.ok(&[
        "skill",
        "character-identity",
        p,
        "--derive",
        "--allow-missing-references",
    ]);
    s.ok(&["handoff", "prepare", p]);
    let before = read(dir.join("project.json"))["handoff"].clone();

    s.ok(&[
        "skill",
        "transition",
        p,
        "BLOCKED",
        "--warning",
        "image-capability-unavailable",
    ]);
    let after = read(dir.join("project.json"));
    assert_eq!(after["status"], "BLOCKED");
    assert_eq!(after["blocked_reason"], "image-capability-unavailable");
    assert_eq!(after["handoff"], before);
}

#[test]
fn interrupted_reference_requires_regeneration_without_losing_attempts() {
    let s = Sandbox::new("interrupted-reference");
    let dir = s.0.join("interrupted-two-page");
    fixture::copy_fixture(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/interrupted-two-page")
            .as_path(),
        &dir,
    );
    let p = dir.to_str().unwrap();
    let attempt = dir.join("panels/attempts/p01-02/attempt-01.png");
    let before = fs::read(&attempt).unwrap();
    let manifest = fs::read(dir.join("project.json")).unwrap();
    assert_eq!(s.ok(&["status", p])["status"], "BLOCKED");
    for _ in 0..2 {
        let plan = s.ok(&["skill", "resume-plan", p]);
        for id in ["p01-01", "p01-02"] {
            assert!(
                plan.as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["artifact"] == id && row["action"] == "regenerate"),
                "{plan}"
            );
        }
        assert_eq!(fs::read(&attempt).unwrap(), before);
        assert_eq!(fs::read(dir.join("project.json")).unwrap(), manifest);
    }
}

#[test]
fn archived_legacy_manifest_is_read_only_until_migrated() {
    let s = Sandbox::new("archived-legacy");
    let bytes = include_bytes!("../../../tests/fixtures/project-schema-1.0/project.json");
    let file = s.0.join("project.json");
    fs::write(&file, bytes).unwrap();
    let p = s.0.to_str().unwrap();
    assert_eq!(s.ok(&["status", p])["schema_version"], "1.0");
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(s.ok(&["skill", "migrate-schema", p])["migrated"], true);
    assert_eq!(read(file)["schema_version"], "1.1");
}
