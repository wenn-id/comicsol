use comic_sol_native_status::StudioEngine;
use serde_json::{Value, json};
use std::{fs, path::Path};

#[test]
fn studio_contract_and_root_isolation() {
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("comic-sol-studio-{}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let a = StudioEngine::open(&temp.join("one")).unwrap();
    let b = StudioEngine::open(&temp.join("two")).unwrap();
    assert_eq!(a.tools().len(), 18);
    assert!(StudioEngine::open(Path::new("relative")).is_err());
    let call = |engine: &StudioEngine, name: &str, arguments: Value| {
        engine.call(&serde_json::to_vec(&json!({"name":name,"arguments":arguments})).unwrap())
    };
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
    fs::remove_dir_all(temp).unwrap();
}
