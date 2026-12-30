use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

fn binary() -> std::ffi::OsString {
    std::env::var_os("COMIC_SOL_NATIVE_TEST_EXE")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_comic-sol").into())
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(args: &[&str]) -> Value {
    let out = Command::new(binary())
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["ok"], out.status.success(), "{body}");
    assert!(body["command"].as_str().unwrap().split('.').next() == Some(args[0]));
    body
}

#[test]
fn native_cli_mcp_and_schema_boundary() {
    let path = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("comic-sol-test-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let root = Scratch(path);
    let dir = root.0.to_str().unwrap();
    let start = cli(&[
        "init",
        "--output-root",
        dir,
        "--title",
        "Native Test",
        "--starter",
        "minimal-one-page",
    ]);
    assert_eq!(start["ok"], true, "{start}");
    let id = start["data"]["project_id"].as_str().unwrap();
    let project = root.0.join(id);
    let path = project.to_str().unwrap();
    let status = cli(&["status", path]);
    assert_eq!(status["data"]["project_id"], id);
    let mut server = Command::new(binary())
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
    let file = project.join("project.json");
    let mut unknown = manifest;
    unknown["schema_version"] = json!("99.0");
    let bytes = serde_json::to_vec(&unknown).unwrap();
    fs::write(&file, &bytes).unwrap();
    assert_eq!(cli(&["status", path])["ok"], false);
    assert_eq!(fs::read(file).unwrap(), bytes);
}

#[test]
fn starter_resume_and_portable_roundtrip() {
    let path = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("comic-sol-handoff-{}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let root = Scratch(path);
    let dir = root.0.to_str().unwrap();
    let start = cli(&[
        "init",
        "--output-root",
        dir,
        "--title",
        "Transfer",
        "--starter",
        "minimal-one-page",
    ]);
    let id = start["data"]["project_id"].as_str().unwrap();
    let project = root.0.join(id);
    let p = project.to_str().unwrap();
    let resume = cli(&["resume", p]);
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
        let result = cli(&args);
        assert_eq!(result["ok"], true, "{result}");
    }
    let restored = dest.join(id);
    assert_eq!(
        cli(&["status", restored.to_str().unwrap()])["data"],
        cli(&["status", p])["data"]
    );
}
