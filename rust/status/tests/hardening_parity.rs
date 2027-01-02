mod common;
use common::{Sandbox, read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::time::Instant;

fn sha256(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}

fn save_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = serde_json::to_vec_pretty(value).unwrap();
    bytes.push(b'\n');
    fs::write(path, bytes).unwrap();
}

#[test]
fn error_taxonomy_normalization_modes_and_doctor_shaping() {
    let s = Sandbox::new("hardening-taxonomy");
    let root = s.0.to_str().unwrap();

    // 1. Doctor reports raster shaping backend ("raqm" on Linux, "basic" on Windows/macOS).
    let doctor = s.ok(&["doctor", "--output-root", root]);
    let raster_check = doctor["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "raster")
        .unwrap();
    let shaping = raster_check["details"]["shaping"].as_str().unwrap();
    assert!(
        matches!(shaping, "raqm" | "basic"),
        "unexpected shaping: {shaping}"
    );

    // 2. Missing project I/O error (CS-PROJ-002) omits `detail` and `legacy_category`.
    let missing_dir = s.0.join("does-not-exist");
    let missing = s.invoke(&["status", missing_dir.to_str().unwrap()], None, false);
    assert_eq!(missing["error"]["code"], "CS-PROJ-002");
    assert!(missing["error"].get("detail").is_none());
    assert!(missing["error"].get("legacy_category").is_none());

    // 3. Normalization modes (exact, fit, crop) + CS-IMG-001 on unsupported/corrupt input.
    let init = s.ok(&[
        "init",
        "--output-root",
        root,
        "--title",
        "Norm Test",
        "--starter",
        "minimal-one-page",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();

    let raw_png = dir.join("panels/raw/p01-01.png");
    image::RgbImage::from_pixel(600, 900, image::Rgb([100, 120, 140]))
        .save(&raw_png)
        .unwrap();

    // Exact mismatch -> invalid input.
    let mismatch = s.invoke(
        &[
            "skill",
            "normalize-panel",
            p,
            "--panel",
            "p01-01",
            "--source",
            "panels/raw/p01-01.png",
            "--width",
            "1000",
            "--height",
            "1000",
            "--mode",
            "exact",
        ],
        None,
        false,
    );
    assert_eq!(mismatch["error"]["code"], "CS-PROJ-001");

    // Fit mode succeeds and records paste_origin.
    s.ok(&[
        "skill",
        "normalize-panel",
        p,
        "--panel",
        "p01-01",
        "--source",
        "panels/raw/p01-01.png",
        "--width",
        "1000",
        "--height",
        "1000",
        "--mode",
        "fit",
    ]);
    let norm_fit = read(dir.join("panels/p01-01/normalization.json"));
    assert_eq!(norm_fit["operation"]["mode"], "fit");
    assert_eq!(norm_fit["clean"]["size"], json!([1000, 1000]));

    // Crop mode succeeds and records crop_box.
    s.ok(&[
        "skill",
        "normalize-panel",
        p,
        "--panel",
        "p01-01",
        "--source",
        "panels/raw/p01-01.png",
        "--width",
        "1000",
        "--height",
        "1000",
        "--mode",
        "crop",
    ]);
    let norm_crop = read(dir.join("panels/p01-01/normalization.json"));
    assert_eq!(norm_crop["operation"]["mode"], "crop");
    assert!(norm_crop["operation"]["crop_box"].is_array());

    // Corrupt image -> CS-IMG-001.
    let bad_img = dir.join("panels/raw/corrupt.png");
    fs::write(&bad_img, b"not a valid image").unwrap();
    let img_err = s.invoke(
        &[
            "skill",
            "normalize-panel",
            p,
            "--panel",
            "p01-01",
            "--source",
            "panels/raw/corrupt.png",
            "--width",
            "600",
            "--height",
            "900",
            "--mode",
            "exact",
        ],
        None,
        false,
    );
    assert_eq!(img_err["error"]["code"], "CS-IMG-001");

    // 4. Font policy error -> CS-FONT-001.
    let font_err = s.invoke(
        &["skill", "letter", p, "--font-script", "bad-spec-without-eq"],
        None,
        false,
    );
    assert_eq!(font_err["error"]["code"], "CS-FONT-001");

    // 5. Font coverage inventory succeeds.
    let cov = s.ok(&["skill", "font-coverage"]);
    assert!(cov.is_object());
    assert_eq!(cov["kind"], "font-coverage-inventory");
    assert_eq!(cov["schema_version"], "1.0");
    for (role, name) in [
        ("regular", "ComicNeue-Regular.ttf"),
        ("bold", "ComicNeue-Bold.ttf"),
        ("fallback", "NotoSans-Regular.ttf"),
    ] {
        assert_eq!(cov["fonts"][role]["font_id"], name);
    }
    assert_eq!(
        cov["summary"]["bundled_target_scripts"],
        json!(["latin", "greek", "cyrillic"])
    );
    assert!(cov["summary"]["covered_codepoints"].as_u64().unwrap() > 100);
    assert!(!cov["fonts"].as_object().unwrap().is_empty());
}

#[test]
fn dogfood_report_validation_and_offline_summary_aggregation() {
    let s = Sandbox::new("dogfood-summary");
    let root = s.0.to_str().unwrap();

    let mut report_paths = Vec::new();
    for (idx, (title, alias, setup_m, first_m, pdf_m, friction)) in [
        ("Story One", "creator-alpha", "5", "20", "30", "setup"),
        ("Story Two", "creator-beta", "9", "30", "40", "lettering"),
        ("Story Three", "creator-gamma", "15", "40", "50", "setup"),
    ]
    .into_iter()
    .enumerate()
    {
        let init = s.ok(&[
            "init",
            "--output-root",
            root,
            "--title",
            title,
            "--starter",
            "minimal-one-page",
        ]);
        let dir = s.0.join(init["project_id"].as_str().unwrap());
        let p = dir.to_str().unwrap();
        let out_file = s.0.join(format!("report-{idx}.json"));

        // Preview without consent works.
        let preview = s.ok(&[
            "dogfood",
            "preview",
            "--setup-minutes",
            setup_m,
            "--first-project-minutes",
            first_m,
            "--pdf-minutes",
            pdf_m,
            "--manual-intervention",
            "no",
            "--would-use-again",
            "yes",
            "--cohort-alias",
            alias,
            "--friction",
            friction,
            p,
        ]);
        assert_eq!(preview["consent"]["share_report"], false);

        // Persisted report with explicit consent works and passes validation.
        s.ok(&[
            "dogfood",
            "report",
            "--setup-minutes",
            setup_m,
            "--first-project-minutes",
            first_m,
            "--pdf-minutes",
            pdf_m,
            "--manual-intervention",
            "no",
            "--would-use-again",
            "yes",
            "--failed-resume-attempts",
            "0",
            "--cohort-alias",
            alias,
            "--friction",
            friction,
            "--consent-to-share",
            "--output",
            out_file.to_str().unwrap(),
            p,
        ]);
        let validated = s.ok(&["dogfood", "validate", out_file.to_str().unwrap()]);
        assert_eq!(validated["consent"]["share_report"], true);
        report_paths.push(out_file);
        if idx == 0 {
            fs::File::create(dir.join("logs/events.jsonl"))
                .unwrap()
                .set_len(8 * 1024 * 1024 + 1)
                .unwrap();
            let error = s.invoke(
                &[
                    "dogfood",
                    "preview",
                    "--setup-minutes",
                    setup_m,
                    "--first-project-minutes",
                    first_m,
                    "--pdf-minutes",
                    pdf_m,
                    "--manual-intervention",
                    "no",
                    "--would-use-again",
                    "yes",
                    "--cohort-alias",
                    alias,
                    "--friction",
                    friction,
                    p,
                ],
                None,
                false,
            );
            assert_eq!(error["error"]["code"], "CS-SEC-002");
        }
    }

    // Aggregate all 3 consented reports via `comic-sol dogfood summary`.
    let json_out = s.0.join("summary/dogfood-summary.json");
    let md_out = s.0.join("summary/dogfood-summary.md");
    let summary = s.ok(&[
        "dogfood",
        "summary",
        "--report",
        report_paths[0].to_str().unwrap(),
        "--report",
        report_paths[1].to_str().unwrap(),
        "--report",
        report_paths[2].to_str().unwrap(),
        "--json-output",
        json_out.to_str().unwrap(),
        "--markdown-output",
        md_out.to_str().unwrap(),
    ]);
    assert_eq!(summary["kind"], "comic-sol-dogfood-summary");
    assert_eq!(summary["schema_version"], "1.0");
    assert_eq!(summary["sample"]["reports"], 3);
    assert_eq!(summary["sample"]["observed_cohort_aliases"], 3);
    assert_eq!(summary["sample"]["gate_status"], "insufficient-evidence");
    assert_eq!(
        summary["sample"]["collection_window"],
        "below-target-window"
    );
    assert_eq!(
        summary["metrics"]["durations"]["setup"]["median_minutes"],
        9
    );
    assert_eq!(
        summary["metrics"]["durations"]["first_project"]["median_minutes"],
        30
    );
    assert_eq!(
        summary["metrics"]["durations"]["verified_pdf"]["median_minutes"],
        40
    );
    assert_eq!(summary["metrics"]["friction_category_counts"]["setup"], 2);
    assert_eq!(
        summary["metrics"]["friction_category_counts"]["lettering"],
        1
    );
    assert!(json_out.is_file());
    let md_text = fs::read_to_string(&md_out).unwrap();
    assert!(md_text.contains("# Comic Sol dogfood summary"));
    assert!(md_text.contains("Deterministic mechanics"));
    assert!(md_text.contains("Opt-in creator adoption evidence"));

    // Duplicate canonical report input must fail closed.
    let dup = s.invoke(
        &[
            "dogfood",
            "summary",
            "--report",
            report_paths[0].to_str().unwrap(),
            "--report",
            report_paths[0].to_str().unwrap(),
            "--json-output",
            s.0.join("dup.json").to_str().unwrap(),
            "--markdown-output",
            s.0.join("dup.md").to_str().unwrap(),
        ],
        None,
        false,
    );
    assert!(
        dup["error"]["detail"]
            .as_str()
            .unwrap()
            .contains("duplicate")
    );

    // Identical JSON & Markdown output paths must fail closed.
    let same_path = s.0.join("same.out");
    let same = s.invoke(
        &[
            "dogfood",
            "summary",
            "--report",
            report_paths[0].to_str().unwrap(),
            "--json-output",
            same_path.to_str().unwrap(),
            "--markdown-output",
            same_path.to_str().unwrap(),
        ],
        None,
        false,
    );
    assert!(
        same["error"]["detail"]
            .as_str()
            .unwrap()
            .contains("different files")
    );
}

#[test]
fn large_four_page_twelve_panel_end_to_end_stress_and_performance() {
    let start_clock = Instant::now();
    let s = Sandbox::new("stress-4p-12panel");
    let root = s.0.to_str().unwrap();

    // Initialize blank 4-page project.
    let src_file = s.0.join("story.txt");
    fs::write(
        &src_file,
        "Four-page rooftop courier adventure across twelve panels.",
    )
    .unwrap();
    let init = s.ok(&[
        "init",
        "--output-root",
        root,
        "--title",
        "Four Page Stress",
        "--source",
        src_file.to_str().unwrap(),
        "--page-count",
        "4",
        "--image-capability-status",
        "available",
        "--image-capability-name",
        "agent-image-generation",
    ]);
    let dir = s.0.join(init["project_id"].as_str().unwrap());
    let p = dir.to_str().unwrap();
    let step = |cmd: &str, args: &[&str]| s.ok(&[&["skill", cmd, p][..], args].concat());

    // Build canonical 4-page, 12-panel (3 panels per page, three-horizontal) plan.
    let story = json!({
        "schema_version": "1.0",
        "title": "Four Page Stress",
        "logline": "A courier crosses four districts to deliver a lantern before dawn.",
        "theme": "Perseverance under pressure",
        "tone": ["adventurous", "crisp"],
        "rating": "teen",
        "setting": "Layered rooftop city at dusk",
        "beginning": "Mira checks the lantern seal on the eastern tower.",
        "turn": "The tram bridge closes and forces a high-wire detour.",
        "climax": "Mira sprints past the signal station as alarms sound.",
        "ending": "The lantern reaches the greenhouse before sunrise.",
        "scenes": [
            {
                "id": "east-tower",
                "purpose": "Establish the courier and lantern parcel",
                "location": "Eastern clock tower roof",
                "time": "Dusk",
                "characters": ["mira"],
                "continuity_anchor": "Brass lantern clipped to Mira's satchel"
            },
            {
                "id": "tram-bridge",
                "purpose": "Escalate the crossing obstacle",
                "location": "Suspended tram bridge",
                "time": "Night",
                "characters": ["mira", "tomas"],
                "continuity_anchor": "Amber signal beacon glowing overhead"
            },
            {
                "id": "greenhouse",
                "purpose": "Resolve the delivery at first light",
                "location": "Glass dome greenhouse",
                "time": "Dawn",
                "characters": ["mira", "tomas"],
                "continuity_anchor": "Warm morning fog across glass panes"
            }
        ]
    });
    let bible = json!({
        "schema_version": "1.0",
        "characters": [
            {
                "id": "mira",
                "name": "Mira",
                "role": "protagonist",
                "age_band": "young-adult",
                "pronouns": "she/her",
                "personality": ["focused", "agile"],
                "motivation": "Deliver the lantern on time",
                "speech": "Concise and practical",
                "reference_path": "references/characters/mira.png",
                "visual_fingerprint": {
                    "silhouette": "Athletic courier in cropped jacket and satchel",
                    "face": "Sharp eyebrows and steady dark eyes",
                    "hair": "Short dark bob tucked behind left ear",
                    "wardrobe": "Teal weatherproof jacket with canvas courier satchel",
                    "palette": ["teal", "charcoal", "brass"],
                    "signature_props": ["brass lantern"],
                    "invariants": ["short dark bob", "teal jacket with satchel"],
                    "avoid": ["long hair", "heavy armor"]
                }
            },
            {
                "id": "tomas",
                "name": "Tomas",
                "role": "ally",
                "age_band": "adult",
                "pronouns": "he/him",
                "personality": ["calm", "observant"],
                "motivation": "Keep the bridge routes clear",
                "speech": "Measured and reassuring",
                "reference_path": "references/characters/tomas.png",
                "visual_fingerprint": {
                    "silhouette": "Tall dispatcher in long coat and visor cap",
                    "face": "Weathered jawline with neat mustache",
                    "hair": "Cropped gray hair under cap",
                    "wardrobe": "Navy rail coat with reflective cuff bands",
                    "palette": ["navy", "amber", "gray"],
                    "signature_props": ["signal whistle"],
                    "invariants": ["navy rail coat", "visor cap"],
                    "avoid": ["helmet", "cape"]
                }
            }
        ]
    });

    // three-horizontal rects: [64, 64, 1472, 736], [64, 832, 1472, 736], [64, 1600, 1472, 736]
    let rects = [
        json!({"x": 64, "y": 64, "width": 1472, "height": 736}),
        json!({"x": 64, "y": 832, "width": 1472, "height": 736}),
        json!({"x": 64, "y": 1600, "width": 1472, "height": 736}),
    ];
    let mut pages = Vec::new();
    for page_num in 1..=4usize {
        let mut panels_arr = Vec::new();
        for panel_ord in 1..=3usize {
            let pid = format!("p{page_num:02}-{panel_ord:02}");
            let scene_id = match page_num {
                1 => "east-tower",
                2 | 3 => "tram-bridge",
                _ => "greenhouse",
            };
            let chars = if page_num == 1 {
                json!(["mira"])
            } else {
                json!(["mira", "tomas"])
            };
            let text_items = match panel_ord {
                1 => json!([{
                    "id": format!("{pid}-t01"),
                    "kind": "caption",
                    "speaker": null,
                    "content": format!("Page {page_num}, opening beat across the district."),
                    "anchor": "top-left",
                    "priority": 1
                }]),
                2 => json!([{
                    "id": format!("{pid}-t01"),
                    "kind": "dialogue",
                    "speaker": "mira",
                    "voice_source": "human",
                    "speaker_anchor": [0.75, 0.75],
                    "content": "Keep moving before the next bell.",
                    "anchor": "top-left",
                    "priority": 1
                }]),
                _ => json!([
                    {
                        "id": format!("{pid}-t01"),
                        "kind": "dialogue",
                        "speaker": "mira",
                        "voice_source": "human",
                        "speaker_anchor": [0.25, 0.75],
                        "content": "Clear path ahead!",
                        "anchor": "top-right",
                        "priority": 1
                    },
                    {
                        "id": format!("{pid}-t02"),
                        "kind": "sfx",
                        "speaker": null,
                        "content": "CLANG",
                        "anchor": "bottom-right",
                        "priority": 2,
                        "render_mode": "deterministic-lettering"
                    }
                ]),
            };
            panels_arr.push(json!({
                "id": pid,
                "order": panel_ord,
                "scene_id": scene_id,
                "rect": rects[panel_ord - 1],
                "beat": format!("Beat {page_num}.{panel_ord} advances the rooftop sprint."),
                "characters": chars,
                "shot": "medium-wide",
                "composition": "Dynamic diagonal framing across rooftop lines",
                "action": "Courier vaults across the tiled ledge",
                "expression": "Determined concentration",
                "lighting": "Warm amber rim light against twilight blue",
                "continuity": ["mira:short dark bob"],
                "negative": ["text", "watermark", "blurry hands"],
                "text": text_items,
            }));
        }
        pages.push(json!({
            "number": page_num,
            "layout": "three-horizontal",
            "panels": panels_arr,
        }));
    }
    let board = json!({"schema_version": "1.0", "pages": pages});

    save_json(&dir.join("plan/story-plan.json"), &story);
    save_json(&dir.join("plan/character-bible.json"), &bible);
    save_json(&dir.join("plan/storyboard.json"), &board);

    s.ok(&["bind-plan", p]);
    step("record-stage", &["planning"]);
    step("transition", &["PLANNED"]);
    step("transition", &["SCRIPTED"]);
    step("record-stage", &["storyboard"]);
    step("transition", &["STORYBOARDED"]);

    // Save references + 12 panel rasters (736x368 scaled exact to 1472x736? Wait: minimum 512px -> use 1472x736 directly!).
    let pixel = image::Rgb([36u8, 62, 92]);
    for name in ["mira", "tomas"] {
        let ref_path = dir.join(format!("references/characters/{name}.png"));
        image::RgbImage::from_pixel(512, 512, pixel)
            .save(ref_path)
            .unwrap();
    }
    step("character-identity", &["--derive"]);
    step("reference-strategy", &["--plan", "--budget", "2"]);
    step("transition", &["REFERENCES_READY"]);

    // Reuse one pre-encoded 1472x736 PNG across all 12 panels for fast deterministic setup.
    let template_png = s.0.join("panel-template.png");
    image::RgbImage::from_pixel(1472, 736, pixel)
        .save(&template_png)
        .unwrap();
    let template_bytes = fs::read(&template_png).unwrap();

    let review = json!({
        "reviewer": "stress-reviewer",
        "method": "offline-fixture",
        "reviewed_at": "2026-08-18T00:00:00Z"
    });
    for page_num in 1..=4usize {
        for panel_ord in 1..=3usize {
            let pid = format!("p{page_num:02}-{panel_ord:02}");
            let attempt = format!("panels/attempts/{pid}-001.png");
            let attempt_path = dir.join(&attempt);
            fs::create_dir_all(attempt_path.parent().unwrap()).unwrap();
            fs::write(&attempt_path, &template_bytes).unwrap();
            fs::write(
                dir.join(format!("prompts/panels/{pid}.txt")),
                format!("Panel {pid}\n"),
            )
            .unwrap();
            step("record-attempt", &[&pid, "initial", &attempt]);
            let raw = step("promote-attempt", &[&pid, &attempt]);
            let clean = step(
                "normalize-panel",
                &[
                    "--panel",
                    &pid,
                    "--source",
                    raw.as_str().unwrap(),
                    "--width",
                    "1472",
                    "--height",
                    "736",
                    "--mode",
                    "exact",
                ],
            );
            let norm = format!("panels/{pid}/normalization.json");
            let mut record: Value =
                serde_json::from_str(include_str!("../../../templates/panel-record.json")).unwrap();
            record["subject_id"] = pid.clone().into();
            record["decision"] = "accept".into();
            record["review"] = review.clone();
            record["unresolved_warnings"] = json!([]);
            record["bindings"]["raw_path"] = raw.clone();
            record["bindings"]["raw_sha256"] = sha256(&dir.join(raw.as_str().unwrap())).into();
            record["bindings"]["raw_width"] = 1472.into();
            record["bindings"]["raw_height"] = 736.into();
            record["bindings"]["clean_path"] = clean.clone();
            record["bindings"]["clean_sha256"] = sha256(&dir.join(clean.as_str().unwrap())).into();
            record["bindings"]["clean_width"] = 1472.into();
            record["bindings"]["clean_height"] = 736.into();
            record["bindings"]["normalization_path"] = norm.clone().into();
            record["bindings"]["normalization_sha256"] = sha256(&dir.join(&norm)).into();
            for c in record["checks"].as_array_mut().unwrap() {
                c["result"] = "pass".into();
                c["reviewer"] = "stress-reviewer".into();
                c["method"] = "offline-fixture".into();
                c["evidence"] = format!("Stress fixture verified {pid} {}", c["id"]).into();
            }
            save_json(&dir.join(format!("qa/panels/{pid}.json")), &record);
            let ctx = step("character-quality", &["--context", &pid]);
            let mut traits = vec![];
            for person in ctx["characters"].as_array().unwrap() {
                for t in person["traits"].as_array().unwrap() {
                    traits.push(json!({
                        "character_id": person["character_id"],
                        "trait": t["trait"],
                        "result": "pass",
                        "severity": "error",
                        "evidence": format!("Stress trait verified for {}", t["trait"]),
                    }));
                }
            }
            s.invoke(
                &[
                    "skill",
                    "character-quality",
                    p,
                    "--record",
                    &pid,
                    "--method",
                    "offline-fixture",
                    "--reviewer",
                    "stress-reviewer",
                ],
                Some(traits.into()),
                true,
            );
        }
    }
    step("quality-sample", &["--mode", "deterministic"]);
    step("record-stage", &["generation"]);
    step("transition", &["PANELS_READY"]);
    step("transition", &["QA_READY"]);

    // Run lettering + 4-page composition via `finalize` (stops at COMPOSED awaiting page QA).
    let blocked = s.invoke(&["finalize", p], None, false);
    assert_eq!(blocked["error"]["code"], "CS-QA-001");
    assert_eq!(read(dir.join("project.json"))["status"], "COMPOSED");

    // Publish native Page QA 2.1 on all 4 pages.
    for page_num in 1..=4usize {
        let num_str = page_num.to_string();
        let ctx = step("page-quality", &["--context", "--page", &num_str]);
        for c in ctx["deterministic_checks"].as_array().unwrap() {
            assert_eq!(c["result"], "pass", "page {page_num}: {c}");
        }
        let mut tail_regions = Vec::new();
        for t in ctx["dialogue_targets"].as_array().unwrap() {
            let mut r = t.clone();
            r["result"] = "pass".into();
            tail_regions.push(r);
        }
        let subjective = json!([
            {
                "id": "face-action-obstruction",
                "result": "pass",
                "severity": "error",
                "evidence": format!("Page {page_num} balloons leave faces clear."),
                "method": "agent-review",
                "reviewer": "stress-reviewer",
                "regions": [{"scope": "page"}],
            },
            {
                "id": "bubble-tail-direction",
                "result": "pass",
                "severity": "error",
                "evidence": format!("Page {page_num} tails point cleanly to Mira."),
                "method": "agent-review",
                "reviewer": "stress-reviewer",
                "regions": tail_regions,
            },
            {
                "id": "accidental-text-watermark",
                "result": "pass",
                "severity": "error",
                "evidence": format!("Page {page_num} has no stray text or watermarks."),
                "method": "agent-review",
                "reviewer": "stress-reviewer",
                "regions": [{"scope": "page"}],
            }
        ]);
        s.invoke(
            &[
                "skill",
                "page-quality",
                p,
                "--publish",
                "--page",
                &num_str,
                "--reviewer",
                "stress-reviewer",
                "--reviewed-at",
                "2026-08-18T12:00:00Z",
            ],
            Some(subjective),
            true,
        );
    }

    // Finalize 4-page PDF + verification + QA report + final validation.
    let done = s.ok(&["finalize", p]);
    assert_eq!(done["status"], "COMPLETE");
    assert_eq!(s.ok(&["validate", p, "--stage", "final"]), json!([]));
    let pdf_ver = read(dir.join("exports/pdf-verification.json"));
    assert_eq!(pdf_ver["page_count"], 4);
    assert_eq!(
        pdf_ver["pdf_sha256"],
        sha256(&dir.join(done["pdf"].as_str().unwrap()))
    );
    let elapsed = start_clock.elapsed();
    assert!(
        elapsed.as_secs() < 180,
        "4-page 12-panel end-to-end stress run took too long: {elapsed:?}"
    );
}
