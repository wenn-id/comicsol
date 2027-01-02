use comic_sol_native_status::{StudioEngine, StudioGateway};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Stdio;
mod common;
use common::Sandbox;

#[test]
fn studio_contract_and_root_isolation() {
    let sandbox = Sandbox::new("studio");
    let temp = sandbox.0.clone();
    let a = StudioEngine::open(&temp.join("one")).unwrap();
    let b = StudioEngine::open(&temp.join("two")).unwrap();
    assert_eq!(a.tools().len(), 18);
    assert!(StudioEngine::open(Path::new("relative")).is_err());
    let call = |engine: &StudioEngine, name: &str, arguments: Value| {
        engine.call(&serde_json::to_vec(&json!({"name":name,"arguments":arguments})).unwrap())
    };
    for args in [
        json!({"title":"Bad","starter":1}),
        json!({"title":"Bad","source_text":"test","request_settings":[]}),
    ] {
        assert!(
            call(&a, "comic_init", args)
                .unwrap_err()
                .to_string()
                .contains("CS-MCP-001")
        );
    }
    assert!(
        a.call(&vec![b' '; 2097153])
            .unwrap_err()
            .to_string()
            .contains("CS-SEC-002")
    );
    for tool in a.tools() {
        let name = tool["name"].as_str().unwrap();
        if name == "comic_doctor" {
            assert!(call(&a, name, json!({})).is_ok());
        } else {
            assert!(
                call(&a, name, json!({}))
                    .unwrap_err()
                    .to_string()
                    .contains("required argument"),
                "{name}"
            );
        }
    }
    let init = call(
        &a,
        "comic_init",
        json!({"title":"Studio","starter":"minimal-one-page"}),
    )
    .unwrap();
    let id = init["result"].as_str().unwrap();
    let params = json!({"project_id":id});
    let status = call(&a, "comic_status", params.clone()).unwrap();
    assert_eq!(status["project_id"], id);
    assert_eq!(status["status"], "STORYBOARDED");
    assert!(call(&b, "comic_status", params.clone()).is_err());
    assert!(call(&b, "comic_status", json!({"project_id":"../one/studio"})).is_err());
    assert!(call(&a, "unknown", params.clone()).is_err());
    assert_eq!(
        call(
            &a,
            "comic_validate",
            json!({"project_id":id,"stage":"storyboard"})
        )
        .unwrap()["result"],
        json!([])
    );
    assert_eq!(
        call(&a, "comic_resume", params).unwrap()["next_action"]["agent_required"],
        "generation"
    );
    for input in [
        vec![255],
        vec![b' '; 2_097_153],
        b"{}".to_vec(),
        b"[]".to_vec(),
    ] {
        assert!(a.call(&input).is_err());
    }
    drop((a, b));
}

#[test]
fn studio_gateway_full_lifecycle_and_stdio_protocol() {
    let sandbox = Sandbox::new("studio-gw");
    let temp = sandbox.0.clone();
    assert!(StudioGateway::open(Path::new("relative")).is_err());
    let gw = StudioGateway::open(&temp).unwrap();

    // 1. Metadata & secret scanner.
    let meta = gw.dispatch("studio.meta", &json!({})).unwrap();
    assert_eq!(meta["protocol_version"], "1.0");
    assert_eq!(meta["archive_suffix"], ".comic-sol-handoff");
    assert_eq!(meta["panel_check_ids"].as_array().unwrap().len(), 7);
    assert_eq!(meta["page_check_ids"].as_array().unwrap().len(), 10);
    assert_eq!(
        gw.dispatch(
            "narrative.check_secret",
            &json!({"text": "sk-1234567890abcdef1234"})
        )
        .unwrap()["has_secret"],
        true
    );
    assert_eq!(
        gw.dispatch(
            "narrative.check_secret",
            &json!({"text": "Quiet rooftop dusk."})
        )
        .unwrap()["has_secret"],
        false
    );

    // 2. Create blank project inside container `c1` -> strictly read-only snapshot never creates lock!
    let created = gw
        .dispatch(
            "project.create",
            &json!({
                "container": "c1",
                "title": "Studio Full Flow",
                "source_text": "Ilya guards a rooftop seedling.",
                "request_settings": {"language": "en", "mode": "short_prompt"},
                "page_count": 1,
            }),
        )
        .unwrap();
    let storage_name = created["storage_name"].as_str().unwrap().to_owned();
    let project_path = temp.join("projects").join(&storage_name);
    let _ = fs::remove_file(project_path.join(".comic-sol.lock"));
    let snap = gw
        .dispatch("project.snapshot", &json!({"storage_name": storage_name}))
        .unwrap();
    assert_eq!(snap["status"], "INIT");
    assert!(
        !project_path.join(".comic-sol.lock").exists(),
        "project.snapshot must remain strictly read-only and never create .comic-sol.lock"
    );

    // 3. Planning input + atomic first plan update (uses starter templates as valid 4-doc bundle).
    let plan_input = gw
        .dispatch(
            "project.planning_input",
            &json!({"storage_name": storage_name}),
        )
        .unwrap();
    assert_eq!(plan_input["title"], "Studio Full Flow");
    assert_eq!(plan_input["page_count"], 1);

    let story_str =
        include_str!("../../../templates/starters/v1/minimal-one-page/plan/story-plan.json");
    let bible_str =
        include_str!("../../../templates/starters/v1/minimal-one-page/plan/character-bible.json");
    let board_str =
        include_str!("../../../templates/starters/v1/minimal-one-page/plan/storyboard.json");
    let starter = gw
        .dispatch(
            "project.create",
            &json!({"container": "c_starter", "title": "Starter", "starter": "minimal-one-page"}),
        )
        .unwrap();
    let starter_storage = starter["storage_name"].as_str().unwrap().to_owned();
    let starter_path = temp.join("projects").join(&starter_storage);
    // Run CLI character-identity --derive --allow-missing-references to get exact identity pack JSON.
    sandbox.ok(&[
        "skill",
        "character-identity",
        starter_path.to_str().unwrap(),
        "--derive",
        "--allow-missing-references",
    ]);
    assert_eq!(
        common::read(starter_path.join("project.json"))["status"],
        "STORYBOARDED"
    );
    let pack_str =
        fs::read_to_string(starter_path.join("plan/character-identity-pack.json")).unwrap();

    let updated = gw
        .dispatch(
            "project.update_plan",
            &json!({
                "storage_name": storage_name,
                "plan": {
                    "storyPlan": story_str,
                    "characterBible": bible_str,
                    "storyboard": board_str,
                    "visualIdentityPack": pack_str,
                }
            }),
        )
        .unwrap();
    assert_eq!(updated["changed"], true);
    assert_eq!(updated["snapshot"]["status"], "STORYBOARDED");
    assert_eq!(updated["snapshot"]["panel_count"], 1);
    assert!(project_path.join("prompts/references/ilya.txt").is_file());
    assert!(project_path.join("prompts/panels/p01-01.txt").is_file());

    let changed_board = board_str.replace("quiet wonder", "bright smile");
    let revised=gw.dispatch("project.update_plan",&json!({"storage_name":storage_name,"plan":{
        "storyPlan":story_str,"characterBible":bible_str,"storyboard":changed_board,"visualIdentityPack":pack_str
    }})).unwrap();
    assert_eq!(revised["snapshot"]["status"], "STORYBOARDED");
    assert!(
        fs::read_to_string(project_path.join("prompts/panels/p01-01.txt"))
            .unwrap()
            .contains("bright smile")
    );
    let subject = json!({"storage_name":storage_name});
    let digest = gw.dispatch("project.state_digest", &subject).unwrap();
    let plan = gw.dispatch("project.read_plan", &subject).unwrap();
    assert_eq!(digest["engine_state"], plan["engine_state"]);
    assert_eq!(
        gw.dispatch("project.migrate_schema", &subject).unwrap()["migrated"],
        false
    );
    let qa = gw
        .dispatch(
            "project.run_qa",
            &json!({"storage_name":storage_name,"stage":"storyboard"}),
        )
        .unwrap();
    assert_eq!(qa["qa"]["valid"], true, "{qa}");

    // 4. Handoff prepare (reference phase) + raster validate/normalize + structured CS-HANDOFF-003 error!
    let prep_ref = gw
        .dispatch("handoff.prepare", &json!({"storage_name": storage_name}))
        .unwrap();
    assert_eq!(prep_ref["prepared"]["phase"], "reference");
    let ref_job_id = prep_ref["ready_requests"][0]["job_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let inspect = gw.dispatch("handoff.inspect", &subject).unwrap();
    assert!(gw.dispatch("handoff.record_failure", &json!({"storage_name":storage_name,"job_id":ref_job_id,"attempt":0,"category":"executor-failure"})).is_err());
    assert_eq!(gw.dispatch("handoff.inspect", &subject).unwrap(), inspect);

    // Stage an undersized raster -> must fail with CS-HANDOFF-003 and structured `issues` starting with "result raster:"!
    let small_path = temp.join("staging/too-small.png");
    image::RgbImage::from_pixel(128, 128, image::Rgb([80, 90, 100]))
        .save(&small_path)
        .unwrap();
    let bad_frame = gw.handle_frame(
        &serde_json::to_vec(&json!({
            "id": "sub-bad",
            "op": "handoff.submit_raster",
            "params": {
                "storage_name": storage_name,
                "job_id": ref_job_id,
                "staging_raster": "too-small.png",
                "media_type": "image/png",
                "capabilities_used": {"dimensions": false, "localized_edit": false, "reference_images": false}
            }
        }))
        .unwrap(),
    );
    assert_eq!(bad_frame["ok"], false);
    assert_eq!(bad_frame["error"]["code"], "CS-HANDOFF-003");
    assert_eq!(bad_frame["error"]["exception"], "HandoffResultError");
    let issues = bad_frame["error"]["issues"].as_array().unwrap();
    assert!(
        issues
            .iter()
            .all(|v| v.as_str().unwrap().starts_with("result raster:")),
        "expected 'result raster:' prefix in {issues:?}"
    );

    // Stage a valid JPEG -> normalize to opaque 1024x1024 PNG via Studio `raster.normalize` (no Pillow needed!).
    image::RgbImage::from_pixel(512, 512, image::Rgb([40, 70, 110]))
        .save(temp.join("staging/ref-raw.jpg"))
        .unwrap();
    let val_res = gw
        .dispatch(
            "raster.validate",
            &json!({"staging_input": "ref-raw.jpg", "min_dimension": 512}),
        )
        .unwrap();
    assert_eq!(val_res["format"], "JPEG");
    let norm_res = gw
        .dispatch(
            "raster.normalize",
            &json!({
                "staging_input": "ref-raw.jpg",
                "staging_output": "ref-clean.png",
                "width": 1024,
                "height": 1024,
                "mode": "exact",
            }),
        )
        .unwrap();
    assert_eq!(norm_res["width"], 1024);

    // Submit reference raster.
    let sub_ref = gw
        .dispatch(
            "handoff.submit_raster",
            &json!({
                "storage_name": storage_name,
                "job_id": ref_job_id,
                "staging_raster": "ref-clean.png",
                "media_type": "image/png",
                "capabilities_used": {"dimensions": false, "localized_edit": false, "reference_images": false}
            }),
        )
        .unwrap();
    assert_eq!(sub_ref["duplicate"], false);

    // 5. Handoff prepare (panel phase) + submit panel raster + accepted_raster + committed_promotion.
    let prep_panel = gw
        .dispatch("handoff.prepare", &json!({"storage_name": storage_name}))
        .unwrap();
    assert_eq!(prep_panel["prepared"]["phase"], "panel");
    let panel_req = &prep_panel["ready_requests"][0];
    let panel_job_id = panel_req["job_id"].as_str().unwrap().to_owned();
    let pw = panel_req["width"].as_u64().unwrap() as u32;
    let ph = panel_req["height"].as_u64().unwrap() as u32;
    image::RgbImage::from_pixel(pw, ph, image::Rgb([30, 55, 85]))
        .save(temp.join("staging/panel-01.png"))
        .unwrap();

    let qa = project_path.join("qa/panels/p01-01.json");
    fs::create_dir_all(qa.parent().unwrap()).unwrap();
    fs::write(&qa, br#"{"decision":"accept"}"#).unwrap();
    let before = gw.dispatch("handoff.inspect", &subject).unwrap();
    assert!(gw.dispatch("handoff.submit_raster",&json!({
        "storage_name":storage_name,"job_id":panel_job_id,"staging_raster":"panel-01.png",
        "capabilities_used":{"dimensions":true,"localized_edit":false,"reference_images":true}
    })).is_err());
    assert_eq!(gw.dispatch("handoff.inspect", &subject).unwrap(), before);
    fs::remove_file(qa).unwrap();
    let sub_panel = gw
        .dispatch(
            "handoff.submit_raster",
            &json!({
                "storage_name": storage_name,
                "job_id": panel_job_id,
                "staging_raster": "panel-01.png",
                "media_type": "image/png",
                "capabilities_used": {"dimensions": true, "localized_edit": false, "reference_images": true}
            }),
        )
        .unwrap();
    assert_eq!(sub_panel["promoted_path"], "panels/raw/p01-01.png");
    let panel_sha = sub_panel["accepted"]["raster_sha256"]
        .as_str()
        .unwrap()
        .to_owned();

    let accepted_copy = gw
        .dispatch(
            "handoff.accepted_raster",
            &json!({
                "storage_name": storage_name,
                "job_id": panel_job_id,
                "staging_output": "accepted-copy.png",
            }),
        )
        .unwrap();
    assert_eq!(accepted_copy["sha256"], panel_sha);
    assert!(temp.join("staging/accepted-copy.png").is_file());

    let committed = gw
        .dispatch(
            "handoff.committed_promotion",
            &json!({
                "storage_name": storage_name,
                "job_id": panel_job_id,
                "expected_checksum": panel_sha,
            }),
        )
        .unwrap();
    assert_eq!(committed["committed"], true);
    assert_eq!(committed["details"]["promoted"], true);

    // 6. Panel review input + atomic publish_panel (auto-normalizes & transitions to QA_READY!).
    let p_in = gw
        .dispatch(
            "review.panel_input",
            &json!({"storage_name": storage_name, "panel_id": "p01-01"}),
        )
        .unwrap();
    let mut assessments = Vec::new();
    for person in p_in["context"]["characters"].as_array().unwrap() {
        for t in person["traits"].as_array().unwrap() {
            assessments.push(json!({
                "character_id": person["character_id"],
                "trait": t["trait"],
                "result": "pass",
                "severity": "error",
                "evidence": format!("Studio review matched {}", t["trait"]),
            }));
        }
    }
    let panel_checks: Vec<Value> = [
        "character-identity",
        "anatomy",
        "action",
        "composition",
        "continuity",
        "text-free",
        "technical",
    ]
    .into_iter()
    .map(|id| {
        json!({
            "id": id,
            "result": "pass",
            "severity": "error",
            "evidence": format!("Studio panel check passed for {id}"),
            "method": "studio-visual-review",
            "reviewer": "studio-reviewer",
            "regions": [],
        })
    })
    .collect();
    let manifest_path = project_path.join("project.json");
    let original = fs::read(&manifest_path).unwrap();
    let mut blocked: Value = serde_json::from_slice(&original).unwrap();
    blocked["status"] = "BLOCKED".into();
    fs::write(&manifest_path, serde_json::to_vec(&blocked).unwrap()).unwrap();
    let mut failed = panel_checks.clone();
    failed[1]["result"] = "fail".into();
    assert!(gw.dispatch("review.publish_panel",&json!({"storage_name":storage_name,"panel_id":"p01-01","checks":failed,"character_assessments":assessments})).is_err());
    assert!(!project_path.join("qa/panels/p01-01.json").exists());
    fs::write(&manifest_path, original).unwrap();
    let p_pub = gw
        .dispatch(
            "review.publish_panel",
            &json!({
                "storage_name": storage_name,
                "panel_id": "p01-01",
                "checks": panel_checks,
                "character_assessments": assessments,
            }),
        )
        .unwrap();
    assert_eq!(p_pub["decision"], "accept");
    assert_eq!(p_pub["snapshot"]["status"], "QA_READY");

    // 7. Prepare pages (letter + compose -> COMPOSED).
    let prep_pages = gw
        .dispatch("pages.prepare", &json!({"storage_name": storage_name}))
        .unwrap();
    assert_eq!(prep_pages["snapshot"]["status"], "COMPOSED");

    // 8. Page review input + publish native Page QA 2.1.
    let pg_in = gw
        .dispatch(
            "review.page_input",
            &json!({"storage_name": storage_name, "page_number": 1, "staging_output": "page1.png"}),
        )
        .unwrap();
    assert!(temp.join("staging/page1.png").is_file());
    let mut tail_regions = Vec::new();
    for t in pg_in["dialogue_targets"].as_array().unwrap() {
        let mut r = t.clone();
        r["result"] = "pass".into();
        tail_regions.push(r);
    }
    let pg_pub = gw
        .dispatch(
            "review.publish_page",
            &json!({
                "storage_name": storage_name,
                "page_number": 1,
                "reviewer": "studio-reviewer",
                "checks": [
                    {
                        "id": "face-action-obstruction",
                        "result": "pass",
                        "severity": "error",
                        "evidence": "Caption sits cleanly above character silhouette.",
                        "method": "studio-visual-review",
                        "reviewer": "studio-reviewer",
                        "regions": [{"scope": "page"}],
                    },
                    {
                        "id": "bubble-tail-direction",
                        "result": "pass",
                        "severity": "error",
                        "evidence": "No dialogue tails present on page one.",
                        "method": "studio-visual-review",
                        "reviewer": "studio-reviewer",
                        "regions": tail_regions,
                    },
                    {
                        "id": "accidental-text-watermark",
                        "result": "pass",
                        "severity": "error",
                        "evidence": "No accidental text or watermarks visible.",
                        "method": "studio-visual-review",
                        "reviewer": "studio-reviewer",
                        "regions": [{"scope": "page"}],
                    },
                ]
            }),
        )
        .unwrap();
    assert_eq!(pg_pub["record"]["decision"], "accept");

    let migrated = gw
        .dispatch(
            "review.migrate_page",
            &json!({"storage_name":storage_name,"page_number":1}),
        )
        .unwrap();
    assert_eq!(migrated["migrated"], false);
    assert_eq!(migrated["record"], pg_pub["record"]);

    // 9. Finalize + Export (pdf & archive) + Re-import via `comic-sol studio` stdio subprocess!
    let finalized = gw
        .dispatch("project.finalize", &json!({"storage_name": storage_name}))
        .unwrap();
    assert_eq!(finalized["snapshot"]["status"], "COMPLETE");

    let exported = gw
        .dispatch(
            "project.export",
            &json!({
                "storage_name": storage_name,
                "formats": ["pdf", "archive"],
                "export_dir_name": "proj1",
                "revision": 7,
            }),
        )
        .unwrap();
    let archive_rel = exported["outputs"]["archive"]["export_relative_path"]
        .as_str()
        .unwrap();
    let archive_name = exported["outputs"]["archive"]["filename"].as_str().unwrap();
    fs::copy(
        temp.join("project-exports").join(archive_rel),
        temp.join("staging").join(archive_name),
    )
    .unwrap();

    let next=gw.dispatch("project.export",&json!({"storage_name":storage_name,"formats":["archive"],"export_dir_name":"proj1","revision":7})).unwrap();
    assert_ne!(next["outputs"]["archive"]["filename"], archive_name);
    let tx = project_path.join("logs/transactions/9999");
    fs::create_dir_all(&tx).unwrap();
    fs::write(tx.join("journal.quarantined.json"), b"{}").unwrap();
    let rejected=gw.dispatch("project.export",&json!({"storage_name":storage_name,"formats":["archive"],"export_dir_name":"proj1","revision":8})).unwrap_err();
    assert_eq!(rejected["error"]["code"], "CS-HANDOFF-002");
    // Test live `comic-sol studio --root` stdio subprocess for import + traversal rejection!
    let mut child = sandbox
        .command()
        .args(["studio", "--root", temp.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut first = br#"{"id":1,"op":"studio.meta","params":{}}"#.to_vec();
    first.resize(2097152, b' ');
    first.extend_from_slice(b"\r\n");
    stdin.write_all(&first).unwrap();
    for frame in [
        json!({"id": 2, "op": "project.import", "params": {"container": "c2", "staging_archive": archive_name}}),
        json!({"id": 3, "op": "project.snapshot", "params": {"storage_name": "../escape"}}),
        json!({"id": 4, "op": "raster.validate", "params": {"staging_input": "../escape.png"}}),
    ] {
        writeln!(stdin, "{}", serde_json::to_string(&frame).unwrap()).unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let replies: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[0]["ok"], true);
    assert_eq!(replies[1]["ok"], true);
    assert_eq!(replies[1]["data"]["snapshot"]["status"], "COMPLETE");
    assert_eq!(replies[2]["ok"], false);
    assert_eq!(replies[3]["ok"], false);

    drop(gw);
}

#[test]
fn gateway_rejects_overlong_keys_and_keeps_frame_boundaries() {
    let sandbox = Sandbox::new("gateway-limits");
    let root = sandbox.0.clone();
    let gateway = StudioGateway::open(&root).unwrap();
    for id in ["1e9999", "true", "{}", "[]", "1.5"] {
        let reply = gateway.handle_frame(format!(r#"{{"id":{id},"op":"studio.meta"}}"#).as_bytes());
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["id"], Value::Null);
    }
    for container in [json!("CON"), json!("lpt3"), json!(true)] {
        assert!(
            gateway
                .dispatch(
                    "project.create",
                    &json!({"container":container,"title":"Reserved","starter":"minimal-one-page"})
                )
                .is_err()
        );
    }
    let request = json!({"op":"studio.meta","id":1,"params":{("a".repeat(65537)):0}});
    let reply = gateway.handle_frame(&serde_json::to_vec(&request).unwrap());
    assert_eq!(reply["error"]["code"], "CS-SEC-002");
    for invalid in [b"{".as_slice(), &[0xff], &vec![b' '; 2097153]] {
        assert_eq!(gateway.handle_frame(invalid)["ok"], false);
    }
    let reply = gateway.handle_frame(br#"{"op":"studio.meta","id":2,"params":{}}"#);
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["ok"], true);
    drop(gateway);
}

#[test]
fn raster_constraints_fail_closed_and_decoders_reject_truncation() {
    let sandbox = Sandbox::new("raster-bounds");
    let root = sandbox.0.clone();
    let gateway = StudioGateway::open(&root).unwrap();
    for (name, width, height) in [
        ("wide.png", 43, 7),
        ("portrait.jpg", 11, 53),
        ("square.webp", 21, 21),
    ] {
        let path = root.join("staging").join(name);
        image::RgbImage::from_pixel(width, height, image::Rgb([8, 44, 120]))
            .save(&path)
            .unwrap();
        let params = json!({"staging_input":name});
        let result = gateway.dispatch("raster.validate", &params).unwrap();
        assert_eq!(result["width"], width);
        assert_eq!(result["height"], height);
        for limit in [
            json!(0),
            json!(-1),
            json!(4294967296u64),
            json!("2"),
            json!(100),
        ] {
            assert!(
                gateway
                    .dispatch(
                        "raster.validate",
                        &json!({"staging_input":name,"min_dimension":limit})
                    )
                    .is_err()
            );
        }
        assert!(
            gateway
                .dispatch(
                    "raster.validate",
                    &json!({"staging_input":name,"require_opaque_png":"true"})
                )
                .is_err()
        );
        let bytes = fs::read(&path).unwrap();
        for len in [0, 1, 8, 16] {
            fs::write(&path, &bytes[..len]).unwrap();
            assert!(gateway.dispatch("raster.validate", &params).is_err());
        }
    }
    drop(gateway);
}
