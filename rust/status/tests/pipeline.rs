// Deterministic fixture review records exercise mechanics only. Never accept user paths.
mod common;
use common::{Sandbox, read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;

#[test]
fn render_review_export_and_detect_stale_artifacts() {
    let s = Sandbox::new("pipeline");
    let root = s.0.to_str().unwrap();
    let init = s.ok(&[
        "init",
        "--output-root",
        root,
        "--title",
        "Fixture",
        "--starter",
        "minimal-one-page",
        "--image-capability-status",
        "available",
        "--image-capability-name",
        "agent-image-generation",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();
    let step = |cmd: &str, args: &[&str]| s.ok(&[&["skill", cmd, p][..], args].concat());
    let digest = |name: &str| format!("{:x}", Sha256::digest(fs::read(dir.join(name)).unwrap()));
    let save = |name: &str, value: &Value| {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = serde_json::to_vec_pretty(value).unwrap();
        bytes.push(b'\n');
        fs::write(path, bytes).unwrap();
    };
    let panel = "p01-01";
    let board = "plan/storyboard.json";
    let rect = read(dir.join(board))["pages"][0]["panels"][0]["rect"].clone();
    let w = rect["width"].as_u64().unwrap() as u32;
    let h = rect["height"].as_u64().unwrap() as u32;
    let attempt = "panels/attempts/fixture.png";
    let pixel = image::Rgb([29u8, 57, 80]);
    for path in ["references/characters/ilya.png", attempt] {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        image::RgbImage::from_pixel(w / 2, h / 2, pixel)
            .save(file)
            .unwrap();
    }
    step("character-identity", &["--derive"]);
    step("character-identity", &["--check"]);
    step("reference-strategy", &["--plan", "--budget", "1"]);
    step("transition", &["REFERENCES_READY"]);
    let identity = step("character-identity", &["--panel", panel]);
    let selection = step("reference-strategy", &["--panel", panel, "--budget", "1"]);
    fs::write(
        dir.join("prompts/panels/p01-01.txt"),
        format!(
            "{}\n{}\n",
            identity.as_str().unwrap(),
            selection.as_str().unwrap()
        ),
    )
    .unwrap();
    step("record-attempt", &[panel, "initial", attempt]);
    let raw = step("promote-attempt", &[panel, attempt]);
    let clean = step(
        "normalize-panel",
        &[
            "--panel",
            panel,
            "--source",
            raw.as_str().unwrap(),
            "--width",
            &w.to_string(),
            "--height",
            &h.to_string(),
            "--mode",
            "fit",
        ],
    );
    let norm = "panels/p01-01/normalization.json";
    let review = json!({"reviewer":"fixture-reviewer","method":"offline-fixture","reviewed_at":"2026-08-18T00:00:00Z"});
    let mut record: Value =
        serde_json::from_str(include_str!("../../../templates/panel-record.json")).unwrap();
    record["subject_id"] = panel.into();
    record["decision"] = "accept".into();
    record["review"] = review.clone();
    record["unresolved_warnings"] = json!([]);
    let b = &mut record["bindings"];
    for (key, path) in [
        ("raw", raw.as_str().unwrap()),
        ("clean", clean.as_str().unwrap()),
        ("normalization", norm),
    ] {
        b[format!("{key}_path")] = path.into();
        b[format!("{key}_sha256")] = digest(path).into();
    }
    for (key, value) in [
        ("raw_width", w / 2),
        ("raw_height", h / 2),
        ("clean_width", w),
        ("clean_height", h),
    ] {
        b[key] = value.into();
    }
    for c in record["checks"].as_array_mut().unwrap() {
        c["result"] = "pass".into();
        c["reviewer"] = review["reviewer"].clone();
        c["method"] = review["method"].clone();
        c["evidence"] = format!("Offline fixture observation for {}", c["id"]).into();
    }
    save("qa/panels/p01-01.json", &record);
    let context = step("character-quality", &["--context", panel]);
    let mut traits = vec![];
    for person in context["characters"].as_array().unwrap() {
        for item in person["traits"].as_array().unwrap() {
            traits.push(json!({"character_id":person["character_id"],"trait":item["trait"],"result":"pass","severity":"error","evidence":format!("Offline fixture observation for {}",item["trait"])}));
        }
    }
    s.invoke(
        &[
            "skill",
            "character-quality",
            p,
            "--record",
            panel,
            "--method",
            "offline-fixture",
            "--reviewer",
            "fixture-reviewer",
        ],
        Some(traits.into()),
        true,
    );
    step("repair-strategy", &["--plan"]);
    step("quality-sample", &["--mode", "deterministic"]);
    assert_eq!(s.ok(&["validate", p, "--stage", "panels"]), json!([]));
    step("record-stage", &["generation"]);
    for stage in ["PANELS_READY", "QA_READY"] {
        step("transition", &[stage]);
    }
    let blocked = s.invoke(&["finalize", p], None, false);
    assert_eq!(blocked["error"]["code"], "CS-QA-001");
    assert_eq!(read(dir.join("project.json"))["status"], "COMPOSED");
    assert!(
        !fs::read_dir(dir.join("exports")).unwrap().any(|f| f
            .unwrap()
            .path()
            .extension()
            .is_some_and(|x| x == "pdf"))
    );
    let page = "pages/page-001.png";
    let cache = "cache/composition.json";
    let letter = "panels/p01-01/lettering.json";
    let items = read(dir.join(letter))["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["kind"], "caption");
    assert_eq!(items[0]["reading_order"], 1);
    for (axis, dim, max) in [("x", "width", w), ("y", "height", h)] {
        let pos = items[0]["box"][axis].as_f64().unwrap();
        let size = items[0]["box"][dim].as_f64().unwrap();
        assert!(pos >= 0. && size > 0. && pos + size <= max as f64);
    }
    let mut qa: Value =
        serde_json::from_str(include_str!("../../../templates/page-qa.json")).unwrap();
    let b = &mut qa["bindings"];
    b["composition_cache_sha256"] = digest(cache).into();
    b["layout_name"] = read(dir.join(cache))["pages"][0]["layout"]["name"].clone();
    b["layout_version"] = "1".into();
    b["lettering_sha256s"] = json!([format!("{panel}:{}", digest(letter))]);
    b["normalization_sha256s"] = json!([format!("{panel}:{}", digest(norm))]);
    b["page_height"] = 2400.into();
    b["page_width"] = 1600.into();
    b["page_sha256"] = digest(page).into();
    b["storyboard_sha256"] = digest(board).into();
    for c in qa["checks"].as_array_mut().unwrap() {
        let id = c["id"].as_str().unwrap().to_owned();
        let visual = matches!(
            id.as_str(),
            "face-action-obstruction" | "bubble-tail-direction" | "accidental-text-watermark"
        );
        c["evidence"] = format!("Mechanics-only fixture observation for {id}").into();
        c["result"] = "pass".into();
        c["severity"] = json!(if id == "balloon-crowding" {
            "info"
        } else {
            "error"
        });
        c["method"] = json!(if visual {
            "offline-fixture"
        } else {
            "deterministic-geometry-v1"
        });
        c["reviewer"] = json!(if visual {
            "fixture-reviewer"
        } else {
            "comic-sol"
        });
        c["regions"] = if visual && id != "bubble-tail-direction" {
            json!([{"scope":"page"}])
        } else {
            json!([])
        };
    }
    qa["decision"] = "accept".into();
    qa["unresolved_warnings"] = json!([]);
    qa["review"] = review;
    qa["review"]["method"] = "deterministic-plus-bounded-visual-review".into();
    save("qa/pages/page-001.json", &qa);
    assert_eq!(s.ok(&["validate", p, "--stage", "export-ready"]), json!([]));
    let result = s.ok(&["finalize", p]);
    assert_eq!(result["status"], "COMPLETE");
    assert_eq!(s.ok(&["validate", p, "--stage", "final"]), json!([]));
    let pdf = result["pdf"].as_str().unwrap();
    assert_eq!(
        read(dir.join("exports/pdf-verification.json"))["pdf_sha256"],
        digest(pdf)
    );
    assert!(
        fs::read_to_string(dir.join(result["report"].as_str().unwrap()))
            .unwrap()
            .contains("mechanics-only")
    );
    fs::write(dir.join(pdf), b"truncated").unwrap();
    let invalid = s.invoke(&["validate", p, "--stage", "final"], None, false);
    assert!(!invalid["data"].as_array().unwrap().is_empty());
}
