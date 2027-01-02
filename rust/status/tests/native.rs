use serde_json::{Value, json};
use std::{fs, io::Write, process::Stdio};

mod common;
use common::Sandbox;
fn cli(root: &Sandbox, args: &[&str]) -> Value {
    let out = root.command().arg("--json").args(args).output().unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["ok"], out.status.success(), "{body}");
    assert!(body["command"].as_str().unwrap().split('.').next() == Some(args[0]));
    body
}

#[test]
fn native_cli_mcp_and_schema_boundary() {
    let root = Sandbox::new("native-cli");
    let dir = root.0.to_str().unwrap();
    let start = cli(
        &root,
        &[
            "init",
            "--output-root",
            dir,
            "--title",
            "Native Test",
            "--starter",
            "minimal-one-page",
        ],
    );
    assert_eq!(start["ok"], true, "{start}");
    let id = start["data"]["project_id"].as_str().unwrap();
    let project = root.0.join(id);
    let path = project.to_str().unwrap();
    let status = cli(&root, &["status", path]);
    assert_eq!(status["data"]["project_id"], id);
    let mut server = root
        .command()
        .args(["mcp", "--root", dir])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
        ),
        (2, "tools/list", json!({})),
        (
            3,
            "tools/call",
            json!({"name":"comic_status","arguments":{"project_id":id}}),
        ),
        (
            4,
            "tools/call",
            json!({"name":"comic_status","arguments":{"project_id":"../outside"}}),
        ),
    ] {
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    }
    let mut exact = br#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#.to_vec();
    exact.resize(2097152, b' ');
    exact.extend_from_slice(b"\r\n");
    input.write_all(&exact).unwrap();
    input
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":null,\"method\":\"tools/list\"}\n")
        .unwrap();
    drop(input);
    let result = server.wait_with_output().unwrap();
    assert!(result.status.success());
    let replies: Vec<Value> = String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 18);
    let manifest: Value =
        serde_json::from_str(replies[2]["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(manifest, status["data"]);
    assert_eq!(replies[3]["result"]["isError"], true);
    assert_eq!(replies[4]["id"], 5);
    assert_eq!(replies[5]["error"]["code"], -32600);
    let file = project.join("project.json");
    assert_eq!(common::read(&file)["project_id"], id);
    let mut unknown = manifest;
    unknown["schema_version"] = json!("99.0");
    let bytes = serde_json::to_vec(&unknown).unwrap();
    fs::write(&file, &bytes).unwrap();
    assert_eq!(cli(&root, &["status", path])["ok"], false);
    assert_eq!(fs::read(file).unwrap(), bytes);
}

#[test]
fn starter_resume_and_portable_roundtrip() {
    let root = Sandbox::new("native-roundtrip");
    let dir = root.0.to_str().unwrap();
    let start = cli(
        &root,
        &[
            "init",
            "--output-root",
            dir,
            "--title",
            "Transfer",
            "--starter",
            "minimal-one-page",
        ],
    );
    let id = start["data"]["project_id"].as_str().unwrap();
    let project = root.0.join(id);
    let p = project.to_str().unwrap();
    let resume = cli(&root, &["resume", p]);
    assert_eq!(
        resume["data"]["preserved"],
        json!(["planning", "storyboard"])
    );
    assert_eq!(
        resume["data"]["next_action"],
        json!({"agent_required":"generation"})
    );
    fs::write(
        project.join("prompts/references/ilya.txt"),
        "Ilya in a neutral pose.",
    )
    .unwrap();
    fs::write(
        project.join("prompts/panels/p01-01.txt"),
        "Protect the rooftop seedling.",
    )
    .unwrap();
    let archive = root.0.join("transfer.comic-sol-handoff");
    let dest = root.0.join("imported");
    fs::create_dir(&dest).unwrap();
    let archive = archive.to_str().unwrap();
    for args in [
        vec![
            "skill",
            "character-identity",
            p,
            "--derive",
            "--allow-missing-references",
        ],
        vec!["handoff", "prepare", p],
        vec!["handoff", "export", p, "--output", archive],
        vec![
            "handoff",
            "import",
            archive,
            "--output-root",
            dest.to_str().unwrap(),
        ],
    ] {
        let result = cli(&root, &args);
        assert_eq!(result["ok"], true, "{result}");
    }
    for args in [
        vec![
            "skill",
            "override-panel",
            p,
            "p01-01",
            "--reason",
            "missing review",
        ],
        vec![
            "skill",
            "sfx-repair",
            p,
            "--panel",
            "p01-01",
            "--text-id",
            "missing",
            "--reason",
            "missing effect",
        ],
        vec!["skill", "invalidate", p, "unknown"],
        vec![
            "handoff",
            "accept-result",
            p,
            "--job",
            "missing",
            "--attempt",
            "1",
            "--executor-kind",
            "external-tool",
            "--executor-id",
            "fixture",
            "--path",
            "missing.png",
        ],
        vec![
            "handoff",
            "record-failure",
            p,
            "--job",
            "missing",
            "--attempt",
            "1",
            "--executor-kind",
            "external-tool",
            "--executor-id",
            "fixture",
            "--category",
            "unknown",
        ],
    ] {
        let before = fs::read(project.join("project.json")).unwrap();
        let result = root.invoke(&args, None, false);
        assert!(result["error"]["code"].as_str().unwrap().starts_with("CS-"));
        assert_eq!(fs::read(project.join("project.json")).unwrap(), before);
    }
    let restored = dest.join(id);
    let mut corrupt = fs::read(archive).unwrap();
    let from = b"project/";
    for i in 0..corrupt.len() - from.len() {
        if &corrupt[i..i + from.len()] == from {
            corrupt[i..i + from.len()].copy_from_slice(b"../evil/");
        }
    }
    let invalid = root.0.join("bad.comic-sol-handoff");
    fs::write(&invalid, corrupt).unwrap();
    let isolated = root.0.join("isolated");
    fs::create_dir(&isolated).unwrap();
    let err = root.invoke(
        &[
            "handoff",
            "import",
            invalid.to_str().unwrap(),
            "--output-root",
            isolated.to_str().unwrap(),
        ],
        None,
        false,
    );
    assert_eq!(err["error"]["code"], "CS-HANDOFF-002");
    assert_eq!(fs::read_dir(isolated).unwrap().count(), 0);
    assert!(!root.0.join("evil").exists());
    assert_eq!(
        cli(&root, &["status", restored.to_str().unwrap()])["data"],
        root.ok(&["status", p])
    );
}
