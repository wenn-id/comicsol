mod common;
#[path = "common/fixture.rs"]
mod fixture;
use common::{Sandbox, read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

fn sha256(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}

fn save_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = serde_json::to_vec_pretty(value).unwrap();
    bytes.push(b'\n');
    fs::write(path, bytes).unwrap();
}

/// Set up a composed dialogue-two-page project ready for Page QA 2.1 testing.
fn setup_composed_dialogue_project(s: &Sandbox) -> PathBuf {
    let init = s.ok(&[
        "init",
        "--output-root",
        s.0.to_str().unwrap(),
        "--title",
        "Page QA Fixture",
        "--starter",
        "dialogue-two-page",
        "--image-capability-status",
        "available",
        "--image-capability-name",
        "agent-image-generation",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();
    let step = |cmd: &str, args: &[&str]| s.ok(&[&["skill", cmd, p][..], args].concat());
    let board = read(dir.join("plan/storyboard.json"));
    let bible = read(dir.join("plan/character-bible.json"));

    let pixel = image::Rgb([44u8, 88, 120]);
    for ch in bible["characters"].as_array().unwrap() {
        let rel = ch["reference_path"].as_str().unwrap();
        let file = dir.join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        image::RgbImage::from_pixel(512, 512, pixel)
            .save(file)
            .unwrap();
    }
    step("character-identity", &["--derive"]);
    step("reference-strategy", &["--plan", "--budget", "2"]);
    step("transition", &["REFERENCES_READY"]);

    let review = json!({
        "reviewer": "fixture-reviewer",
        "method": "offline-fixture",
        "reviewed_at": "2026-08-18T00:00:00Z"
    });
    for page in board["pages"].as_array().unwrap() {
        for panel in page["panels"].as_array().unwrap() {
            let pid = panel["id"].as_str().unwrap();
            let w = panel["rect"]["width"].as_u64().unwrap() as u32;
            let h = panel["rect"]["height"].as_u64().unwrap() as u32;
            let attempt = format!("panels/attempts/{pid}-001.png");
            let file = dir.join(&attempt);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            image::RgbImage::from_pixel(w, h, pixel)
                .save(&file)
                .unwrap();
            fs::write(
                dir.join(format!("prompts/panels/{pid}.txt")),
                format!("Prompt {pid}\n"),
            )
            .unwrap();
            step("record-attempt", &[pid, "initial", &attempt]);
            let raw = step("promote-attempt", &[pid, &attempt]);
            let clean = step(
                "normalize-panel",
                &[
                    "--panel",
                    pid,
                    "--source",
                    raw.as_str().unwrap(),
                    "--width",
                    &w.to_string(),
                    "--height",
                    &h.to_string(),
                    "--mode",
                    "exact",
                ],
            );
            let norm = format!("panels/{pid}/normalization.json");
            let mut record: Value =
                serde_json::from_str(include_str!("../../../templates/panel-record.json")).unwrap();
            record["subject_id"] = pid.into();
            record["decision"] = "accept".into();
            record["review"] = review.clone();
            record["unresolved_warnings"] = json!([]);
            record["bindings"]["raw_path"] = raw.clone();
            record["bindings"]["raw_sha256"] = sha256(&dir.join(raw.as_str().unwrap())).into();
            record["bindings"]["raw_width"] = w.into();
            record["bindings"]["raw_height"] = h.into();
            record["bindings"]["clean_path"] = clean.clone();
            record["bindings"]["clean_sha256"] = sha256(&dir.join(clean.as_str().unwrap())).into();
            record["bindings"]["clean_width"] = w.into();
            record["bindings"]["clean_height"] = h.into();
            record["bindings"]["normalization_path"] = norm.clone().into();
            record["bindings"]["normalization_sha256"] = sha256(&dir.join(&norm)).into();
            for c in record["checks"].as_array_mut().unwrap() {
                c["result"] = "pass".into();
                c["reviewer"] = "fixture-reviewer".into();
                c["method"] = "offline-fixture".into();
                c["evidence"] = format!("Fixture check passed for {pid} {}", c["id"]).into();
            }
            save_json(&dir.join(format!("qa/panels/{pid}.json")), &record);
            let ctx = step("character-quality", &["--context", pid]);
            if !ctx["characters"].as_array().unwrap().is_empty() {
                let mut traits = vec![];
                for person in ctx["characters"].as_array().unwrap() {
                    for t in person["traits"].as_array().unwrap() {
                        traits.push(json!({
                            "character_id": person["character_id"],
                            "trait": t["trait"],
                            "result": "pass",
                            "severity": "error",
                            "evidence": format!("Fixture trait matches for {}", t["trait"]),
                        }));
                    }
                }
                s.invoke(
                    &[
                        "skill",
                        "character-quality",
                        p,
                        "--record",
                        pid,
                        "--method",
                        "offline-fixture",
                        "--reviewer",
                        "fixture-reviewer",
                    ],
                    Some(traits.into()),
                    true,
                );
            }
        }
    }
    step("quality-sample", &["--mode", "deterministic"]);
    step("record-stage", &["generation"]);
    step("transition", &["PANELS_READY"]);
    step("transition", &["QA_READY"]);
    step("letter", &[]);
    step("record-stage", &["lettering"]);
    step("transition", &["LETTERED"]);
    step("compose", &["--all"]);
    step("record-stage", &["composition"]);
    step("transition", &["COMPOSED"]);
    dir
}

fn subjective_checks_for_context(ctx: &Value) -> Value {
    let mut tail_regions = Vec::new();
    for t in ctx["dialogue_targets"].as_array().unwrap() {
        let mut r = t.clone();
        r["result"] = "pass".into();
        tail_regions.push(r);
    }
    json!([
        {
            "id": "face-action-obstruction",
            "result": "pass",
            "severity": "error",
            "evidence": "Balloons leave all character faces and primary actions unobstructed.",
            "method": "agent-review",
            "reviewer": "test-reviewer",
            "regions": [{"scope": "page"}],
        },
        {
            "id": "bubble-tail-direction",
            "result": "pass",
            "severity": "error",
            "evidence": "Every dialogue balloon tail points toward its authored speaker.",
            "method": "agent-review",
            "reviewer": "test-reviewer",
            "regions": tail_regions,
        },
        {
            "id": "accidental-text-watermark",
            "result": "pass",
            "severity": "error",
            "evidence": "Only authored comic lettering appears; no stray text or watermarks.",
            "method": "agent-review",
            "reviewer": "test-reviewer",
            "regions": [{"scope": "page"}],
        }
    ])
}

#[test]
fn native_page_qa_publish_deterministic_failures_and_v20_migration() {
    let s = Sandbox::new("page-qa-suite");
    let dir = setup_composed_dialogue_project(&s);
    let p = dir.to_str().unwrap();

    // 1. Clean baseline: publish native Page QA 2.1 on pages 1 & 2 -> accept, passes export-ready.
    for page in ["1", "2"] {
        let ctx = s.ok(&["skill", "page-quality", p, "--context", "--page", page]);
        assert_eq!(ctx["deterministic_checks"].as_array().unwrap().len(), 7);
        for check in ctx["deterministic_checks"].as_array().unwrap() {
            assert_eq!(check["result"], "pass", "page {page}: {check}");
        }
        let subjective = subjective_checks_for_context(&ctx);
        let published = s.invoke(
            &[
                "skill",
                "page-quality",
                p,
                "--publish",
                "--page",
                page,
                "--reviewer",
                "test-reviewer",
                "--reviewed-at",
                "2026-08-18T12:00:00Z",
            ],
            Some(subjective),
            true,
        );
        assert_eq!(published["data"], format!("qa/pages/page-00{page}.json"));
        let record = read(dir.join(format!("qa/pages/page-00{page}.json")));
        assert_eq!(record["schema_version"], "2.1");
        assert_eq!(record["decision"], "accept");
        assert_eq!(record["checks"].as_array().unwrap().len(), 10);
    }
    assert_eq!(s.ok(&["validate", p, "--stage", "export-ready"]), json!([]));

    // 2. Test schema 2.0 -> 2.1 migration on page 1.
    let qa1_path = dir.join("qa/pages/page-001.json");
    let orig_qa1 = read(&qa1_path);
    let mut v20 = orig_qa1.clone();
    v20["schema_version"] = json!("2.0");
    v20["bindings"]
        .as_object_mut()
        .unwrap()
        .remove("normalization_sha256s");
    v20["checks"] = json!(
        orig_qa1["checks"]
            .as_array()
            .unwrap()
            .iter()
            .take(7)
            .cloned()
            .collect::<Vec<_>>()
    );
    save_json(&qa1_path, &v20);

    let migrated = s.ok(&["skill", "page-quality", p, "--migrate", "--page", "1"]);
    assert_eq!(migrated["migrated"], true);
    assert_eq!(migrated["record"]["schema_version"], "2.1");
    assert_eq!(migrated["record"]["checks"].as_array().unwrap().len(), 10);
    assert_eq!(s.ok(&["validate", p, "--stage", "export-ready"]), json!([]));

    // Idempotent second migrate on 2.1.
    let migrated2 = s.ok(&["skill", "page-quality", p, "--migrate", "--page", "1"]);
    assert_eq!(migrated2["migrated"], false);

    // 3. Stale page_sha256 must refuse 2.0->2.1 migration without mutating disk.
    let mut stale_v20 = v20.clone();
    stale_v20["bindings"]["page_sha256"] = json!("0".repeat(64));
    save_json(&qa1_path, &stale_v20);
    let stale_before = fs::read(&qa1_path).unwrap();
    let refused = s.invoke(
        &["skill", "page-quality", p, "--migrate", "--page", "1"],
        None,
        false,
    );
    assert!(
        refused["error"]["detail"]
            .as_str()
            .unwrap()
            .contains("page-quality-stale")
    );
    assert_eq!(fs::read(&qa1_path).unwrap(), stale_before);

    // 4. Unknown schema version (1.0) must refuse migration without mutating disk.
    let mut bad_ver = v20.clone();
    bad_ver["schema_version"] = json!("1.0");
    save_json(&qa1_path, &bad_ver);
    let bad_before = fs::read(&qa1_path).unwrap();
    let refused_ver = s.invoke(
        &["skill", "page-quality", p, "--migrate", "--page", "1"],
        None,
        false,
    );
    assert!(
        refused_ver["error"]["detail"]
            .as_str()
            .unwrap()
            .contains("unsupported")
    );
    assert_eq!(fs::read(&qa1_path).unwrap(), bad_before);

    // 5. Mutate lettering.json to trigger deterministic checks: clipped-text, text-overlap,
    //    reading-order, balloon-subject-obstruction, bubble-tail-geometry, and balloon-crowding!
    let letter_path = dir.join("panels/p01-01/lettering.json");
    let orig_letter = fs::read(&letter_path).unwrap();
    let mut geom: Value = serde_json::from_slice(&orig_letter).unwrap();

    // 5a. Clipped text + non-contiguous reading order + detached/missing tail -> fail.
    if let Some(items) = geom["items"].as_array_mut()
        && let Some(first) = items.first_mut()
    {
        first["box"]["x"] = json!(-20);
        first["reading_order"] = json!(5);
        first.as_object_mut().unwrap().remove("tail");
    }
    save_json(&letter_path, &geom);
    let ctx_fail = s.ok(&["skill", "page-quality", p, "--context", "--page", "1"]);
    let find = |checks: &Value, id: &str| {
        checks
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        find(&ctx_fail["deterministic_checks"], "clipped-text")["result"],
        "fail"
    );
    assert_eq!(
        find(&ctx_fail["deterministic_checks"], "reading-order")["result"],
        "fail"
    );

    assert_eq!(
        find(&ctx_fail["deterministic_checks"], "bubble-tail-geometry")["result"],
        "fail"
    );
    let mut extreme: Value = serde_json::from_slice(&orig_letter).unwrap();
    extreme["items"][0]["box"]["x"] = json!(i64::MAX);
    save_json(&letter_path, &extreme);
    let ctx = s.ok(&["skill", "page-quality", p, "--context", "--page", "1"]);
    assert_eq!(
        find(&ctx["deterministic_checks"], "clipped-text")["result"],
        "fail"
    );
    let mut mismatch: Value = serde_json::from_slice(&orig_letter).unwrap();
    mismatch["items"][0]["tail"]["tip"] = json!([0, 0]);
    save_json(&letter_path, &mismatch);
    let ctx = s.ok(&["skill", "page-quality", p, "--context", "--page", "1"]);
    assert_eq!(
        find(&ctx["deterministic_checks"], "bubble-tail-geometry")["result"],
        "fail"
    );
    // 5b. Balloon crowding (>30% coverage) -> warning (not error).
    let mut crowd: Value = serde_json::from_slice(&orig_letter).unwrap();
    let norm = read(dir.join("panels/p01-01/normalization.json"));
    let pw = norm["clean"]["size"][0].as_i64().unwrap();
    let ph = norm["clean"]["size"][1].as_i64().unwrap();
    if let Some(items) = crowd["items"].as_array_mut()
        && let Some(first) = items.first_mut()
    {
        first["box"] = json!({"x": 10, "y": 10, "width": (pw * 7) / 10, "height": (ph * 7) / 10});
    }
    save_json(&letter_path, &crowd);
    let ctx_crowd = s.ok(&["skill", "page-quality", p, "--context", "--page", "1"]);
    let crowd_check = find(&ctx_crowd["deterministic_checks"], "balloon-crowding");
    assert_eq!(crowd_check["result"], "warning");
    assert_eq!(crowd_check["severity"], "warning");

    crowd["items"][0]["box"] = json!({"x":0,"y":0,"width":pw,"height":ph});
    save_json(&letter_path, &crowd);
    let ctx = s.ok(&["skill", "page-quality", p, "--context", "--page", "1"]);
    assert_eq!(
        find(&ctx["deterministic_checks"], "balloon-subject-obstruction")["result"],
        "fail"
    );
    // 5c. Text overlap (two identical boxes) -> text-overlap fail.
    let mut overlap: Value = serde_json::from_slice(&orig_letter).unwrap();
    if let Some(items) = overlap["items"].as_array_mut() {
        let mut dup = items[0].clone();
        dup["id"] = json!("p01-01-dup");
        dup["reading_order"] = json!(items.len() + 1);
        items.push(dup);
    }
    save_json(&letter_path, &overlap);
    let ctx_ov = s.ok(&["skill", "page-quality", p, "--context", "--page", "1"]);
    assert_eq!(
        find(&ctx_ov["deterministic_checks"], "text-overlap")["result"],
        "fail"
    );

    // Restore clean lettering & clean page QA -> finalize succeeds!
    fs::write(&letter_path, &orig_letter).unwrap();
    save_json(&qa1_path, &orig_qa1);
    let done = s.ok(&["finalize", p]);
    assert_eq!(done["status"], "COMPLETE");
    assert_eq!(s.ok(&["validate", p, "--stage", "final"]), json!([]));
}

#[test]
fn archived_page_review_migrates_only_with_rendered_bindings() {
    let s = Sandbox::new("archived-page");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    let dir = s.0.join("valid-one-page");
    fixture::copy_fixture(&fixtures.join("valid-one-page"), &dir);
    let p = dir.to_str().unwrap();
    s.ok(&["skill", "letter", p]);
    s.ok(&["skill", "compose", p, "--all"]);
    let mut record = read(fixtures.join("page-qa-2.0/page-001.json"));
    let path = dir.join("qa/pages/page-001.json");
    let migrate = ["skill", "page-quality", p, "--page", "1", "--migrate"];
    save_json(&path, &record);
    assert!(!s.invoke(&migrate, None, false)["ok"].as_bool().unwrap());
    assert_eq!(read(&path), record);
    // Render-dependent fields are intentionally null in this test fixture.
    let context = s.ok(&["skill", "page-quality", p, "--context", "--page", "1"]);
    for key in [
        "page_sha256",
        "composition_cache_sha256",
        "lettering_sha256s",
    ] {
        record["bindings"][key] = context["bindings"][key].clone();
    }
    let target = &context["dialogue_targets"][0];
    let review = record["checks"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|check| check["id"] == "bubble-tail-direction")
        .unwrap();
    let region = &mut review["regions"][0];
    assert_eq!(region["panel_id"], target["panel_id"]);
    assert_eq!(region["text_id"], target["text_id"]);
    region["tip"] = target["tip"].clone();
    let expected = review["evidence"].clone();
    save_json(&path, &record);
    let result = s.ok(&migrate);
    assert_eq!(result["migrated"], true);
    let current = read(&path);
    assert_eq!(current["schema_version"], "2.1");
    let checks = current["checks"].as_array().unwrap();
    assert_eq!(checks.len(), 10);
    assert!(
        checks
            .iter()
            .any(|check| check["id"] == "bubble-tail-direction" && check["evidence"] == expected)
    );
    assert!(
        !current
            .to_string()
            .contains("Superseded schema-2.0 engine measurement")
    );
    assert_eq!(s.ok(&migrate)["migrated"], false);
}
