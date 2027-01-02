mod common;
use common::{Sandbox, read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;

#[test]
fn catalog_and_byte_bindings() {
    let s = Sandbox::new("catalog");
    let output = s.0.to_str().unwrap();
    let doctor = s.ok(&["doctor", "--output-root", output]);
    assert_eq!(doctor["ready"], true);
    assert_eq!(doctor["healthy"], true);
    for id in [
        "runtime",
        "mcp",
        "raster",
        "templates",
        "fonts",
        "references",
    ] {
        assert!(
            doctor["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["id"] == id && c["status"] == "pass"),
            "{id}: {doctor}"
        );
    }
    for name in ["minimal-one-page", "dialogue-two-page", "action-focused"] {
        let start = s.ok(&[
            "init",
            "--title",
            name,
            "--starter",
            name,
            "--output-root",
            output,
        ]);
        let dir = s.0.join(start["project_id"].as_str().unwrap());
        let p = dir.to_str().unwrap();
        let state = read(dir.join("project.json"));
        assert_eq!(state["schema_version"], "1.1");
        assert_eq!(state["status"], "STORYBOARDED");
        assert_eq!(
            state["handoff"],
            json!({"contract_version":"1.0","locked_scope_sha256":null,"manifest_path":null})
        );
        let board = read(dir.join("plan/storyboard.json"));
        let pages = board["pages"].as_array().unwrap();
        let ids: Vec<_> = pages
            .iter()
            .flat_map(|page| page["panels"].as_array().unwrap())
            .map(|panel| &panel["id"])
            .collect();
        assert_eq!(state["settings"]["page_count"], pages.len());
        assert_eq!(state["settings"]["panel_count"], ids.len());
        assert_eq!(state["panels"], json!(ids));
        assert_eq!(state["artifacts"].as_object().unwrap().len(), 3);
        for (key, file) in [
            ("story_plan", "story-plan"),
            ("character_bible", "character-bible"),
            ("storyboard", "storyboard"),
        ] {
            let path = format!("plan/{file}.json");
            let bytes = fs::read(dir.join(&path)).unwrap();
            assert_eq!(state["artifacts"][key]["path"], path);
            assert_eq!(
                state["artifacts"][key]["sha256"],
                format!("{:x}", Sha256::digest(&bytes))
            );
        }
        let cache = read(dir.join("logs/stage-cache.json"));
        assert_eq!(
            cache["stages"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["planning", "storyboard"]
        );
        assert_eq!(s.ok(&["validate", p, "--stage", "storyboard"]), json!([]));
        assert_eq!(
            s.ok(&["resume", p])["preserved"],
            json!(["planning", "storyboard"])
        );
    }
}

#[test]
fn schema_reads_are_non_mutating() {
    let s = Sandbox::new("versions");
    let p = s.0.to_str().unwrap();
    let file = s.0.join("project.json");
    for version in [
        None,
        Some(json!("1.0")),
        Some(json!("1.1")),
        Some(json!("1.10")),
        Some(json!("0.9")),
        Some(json!(null)),
        Some(json!(1.1)),
        Some(json!("1.01")),
    ] {
        let mut value = json!({"title":"漫画 échantillon","status":"PLANNED"});
        if let Some(v) = &version {
            value["schema_version"] = v.clone();
        }
        let valid =
            version.is_none() || matches!(value["schema_version"].as_str(), Some("1.0" | "1.1"));
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&file, &bytes).unwrap();
        let result = s.invoke(&["status", p], None, valid);
        if valid {
            assert_eq!(
                result["data"]["schema_version"],
                version.unwrap_or(json!("1.0"))
            );
            assert_eq!(result["data"]["title"], value["title"]);
        } else {
            assert!(result["error"]["code"].is_string());
        }
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn reject_invalid_documents_without_rewriting_them() {
    let s = Sandbox::new("limits");
    let file = s.0.join("project.json");
    for bytes in [
        vec![255],
        b"[]".to_vec(),
        b"{".to_vec(),
        vec![b' '; 2_097_153],
        serde_json::to_vec(&json!({"a":"x".repeat(65_537)})).unwrap(),
        serde_json::to_vec(&json!({"a":vec![0;4097]})).unwrap(),
        format!("{{\"a\":{}0{}}}", "[".repeat(65), "]".repeat(65)).into_bytes(),
    ] {
        fs::write(&file, &bytes).unwrap();
        let result = s.invoke(&["status", s.0.to_str().unwrap()], None, false);
        assert_eq!(result["data"], Value::Null);
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn invalid_starters_cannot_allocate_projects() {
    let s = Sandbox::new("conflict");
    let root = s.0.join("not-created");
    for extra in [
        ["--source", "file.txt"],
        ["--request-json", "config.json"],
        ["--page-count", "1"],
    ] {
        let out = s
            .command()
            .arg("--json")
            .args([
                "init",
                "--title",
                "Conflict",
                "--starter",
                "minimal-one-page",
                "--output-root",
                root.to_str().unwrap(),
                extra[0],
                extra[1],
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["command"], Value::Null);
        assert_eq!(result["ok"], false);
        assert_eq!(result["error"]["code"], "CS-CLI-001");
        assert!(
            result["error"]["detail"]
                .as_str()
                .unwrap()
                .contains("cannot be combined")
        );
        assert!(!root.exists());
    }
}

#[test]
fn top_level_help_lists_all_public_commands() {
    let help = Sandbox::new("help")
        .command()
        .arg("--help")
        .output()
        .unwrap();
    assert!(help.status.success());
    let text = String::from_utf8(help.stdout).unwrap();
    let contract: Value = serde_json::from_str(include_str!("../src/cli-contract.json")).unwrap();
    let advertised = text.split_once('{').unwrap().1.split_once('}').unwrap().0;
    for name in contract["names"].as_array().unwrap() {
        assert!(advertised.split(',').any(|item| name == item), "{name}");
    }
    assert!(text.contains("comic-sol skill --help"));
}

#[test]
fn documented_error_categories_match_the_native_contract() {
    let source = include_str!("../src/contract.rs");
    let docs = include_str!("../../../docs/structured-errors.md");
    let pattern = regex::Regex::new(r#""(CS-[A-Z]+-[0-9]+)",\s*"([^"]+)""#).unwrap();
    let expected: std::collections::BTreeMap<_, _> = pattern
        .captures_iter(source)
        .map(|m| (m[1].to_owned(), m[2].to_owned()))
        .collect();
    assert!(!expected.is_empty());
    let actual: std::collections::BTreeMap<_, _> = docs
        .lines()
        .filter(|l| l.starts_with("| `CS-"))
        .map(|line| {
            let mut fields = line.split('`');
            (
                fields.nth(1).unwrap().to_owned(),
                fields.nth(1).unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(actual, expected);
}
