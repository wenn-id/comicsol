mod common;
use common::{Sandbox, read};
use serde_json::{Value, json};
use std::{fs, io::Write, path::Path, process::Stdio};

#[test]
fn client_backup_idempotence_and_project_survival() {
    let s = Sandbox::new("clients");
    let config = s.0.join("home/.cursor/mcp.json");
    let parent = config.parent().unwrap();
    fs::create_dir(parent).unwrap();
    let original=b"{ \"editor\": \"keep\",\r\n  \"mcpServers\": {\"other\": {\"command\": \"stay\"}}\r\n}\r\n";
    fs::write(&config, original).unwrap();
    let dir = s.0.join("projects");
    let output = dir.to_str().unwrap();
    fs::create_dir_all(&dir).unwrap();
    let args = ["--client", "cursor", "--output-root", output];
    let call = |cmd: &str| s.ok(&[&[cmd][..], &args].concat());
    let preview = s.ok(&[&["repair"][..], &args, &["--dry-run"]].concat());
    assert_eq!(preview[2]["status"], "planned");
    assert_eq!(fs::read(&config).unwrap(), original);
    assert_eq!(fs::read_dir(parent).unwrap().count(), 1);
    call("setup");
    let configured = fs::read(&config).unwrap();
    let servers = read(&config)["mcpServers"].clone();
    assert_eq!(servers["other"], json!({"command":"stay"}));
    assert_eq!(servers["comic-sol"]["args"][0], "mcp");
    assert_eq!(servers["comic-sol"]["args"][1], "--root");
    assert_eq!(
        Path::new(servers["comic-sol"]["args"][2].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        dir.canonicalize().unwrap()
    );
    call("setup");
    assert_eq!(fs::read(&config).unwrap(), configured);
    let backups: Vec<_> = fs::read_dir(parent)
        .unwrap()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().contains(".bak-"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(backups[0].path()).unwrap(), original);
    fs::create_dir_all(&dir).unwrap();
    let project = dir.join("existing.txt");
    fs::write(&project, "keep this project").unwrap();
    for _ in 0..2 {
        call("uninstall");
        assert_eq!(fs::read(&config).unwrap(), original);
        assert_eq!(fs::read(&project).unwrap(), b"keep this project");
    }
}

#[test]
fn changed_and_unmanaged_skill_files_survive() {
    let s = Sandbox::new("skills");
    let action = |cmd: &str| s.ok(&[cmd, "--target", "codex", "--scope", "user"]);
    let install = action("skill-install");
    let folder = Path::new(install["destination"].as_str().unwrap());
    assert!(folder.starts_with(s.0.join("home")));
    assert_eq!(
        action("skill-install")["bundle_digest"],
        install["bundle_digest"]
    );
    fs::write(folder.join("SKILL.md"), "local edits").unwrap();
    fs::write(folder.join("mine.txt"), "private").unwrap();
    assert_eq!(action("skill-uninstall")["status"], "preserved");
    assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
    assert_eq!(fs::read(folder.join("SKILL.md")).unwrap(), b"local edits");
    assert_eq!(fs::read(folder.join("mine.txt")).unwrap(), b"private");
}

fn link(target: &Path, path: &Path) -> bool {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(target, path);
    #[cfg(windows)]
    let result = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, path)
    } else {
        std::os::windows::fs::symlink_file(target, path)
    };
    #[cfg(windows)]
    if result
        .as_ref()
        .is_err_and(|e| e.raw_os_error() == Some(1314))
        && std::env::var("COMIC_SOL_REQUIRE_SYMLINK_TESTS").as_deref() != Ok("1")
    {
        eprintln!("Windows denied symlink creation (1314)");
        return false;
    }
    result.unwrap();
    true
}

#[test]
fn codex_toml_preserves_unrelated_entries() {
    let s = Sandbox::new("toml");
    let path = s.0.join("home/.codex/config.toml");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = "# retained\n[mcp_servers.other]\ncommand = 'stay'\n";
    fs::write(&path, original).unwrap();
    for action in ["setup", "uninstall"] {
        s.ok(&[
            action,
            "--client",
            "codex",
            "--output-root",
            s.0.to_str().unwrap(),
        ]);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(original));
        assert_eq!(text.contains("comic-sol"), action == "setup");
    }
}

#[test]
fn client_refuses_linked_configuration() {
    let s = Sandbox::new("link");
    let external = s.0.join("external");
    fs::write(&external, b"{}").unwrap();
    let config = s.0.join("home/.cursor/mcp.json");
    fs::create_dir(config.parent().unwrap()).unwrap();
    if !link(&external, &config) {
        return;
    }
    let result = s.invoke(
        &[
            "repair",
            "--client",
            "cursor",
            "--output-root",
            s.0.to_str().unwrap(),
        ],
        None,
        false,
    );
    assert_eq!(result["error"]["code"], "CS-INSTALL-002");
    assert!(config.is_symlink());
    assert_eq!(fs::read(external).unwrap(), b"{}");
    assert_eq!(fs::read_dir(config.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn mcp_rejects_links_and_keeps_schema() {
    let s = Sandbox::new("mcp");
    let root = s.0.join("projects");
    fs::create_dir(&root).unwrap();
    let outside = s.0.join("outside");
    fs::create_dir(&outside).unwrap();
    let doc = outside.join("project.json");
    fs::write(&doc, b"{}").unwrap();
    if !link(&outside, &root.join("escape")) {
        return;
    }
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::write(nested.join("project.json"), b"{}").unwrap();
    if !link(&doc, &nested.join("late")) {
        return;
    }
    let mut child = s
        .command()
        .arg("mcp")
        .arg("--root")
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for (id, method, params) in [
        (1, "tools/list", json!({})),
        (2, "initialize", json!({"protocolVersion":"2025-11-25"})),
        (3, "tools/list", json!({})),
        (
            4,
            "tools/call",
            json!({"name":"comic_status","arguments":{"project_id":"escape"}}),
        ),
        (
            5,
            "tools/call",
            json!({"name":"comic_status","arguments":{"project_id":"nested"}}),
        ),
    ] {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let replies: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|v| serde_json::from_str(v).unwrap())
        .collect();
    assert_eq!(replies[0]["error"]["code"], -32602);
    let contract: Value = serde_json::from_str(include_str!("../src/mcp-contract.json")).unwrap();
    assert_eq!(replies[2]["result"]["tools"], contract["tools"]);
    for i in [3, 4] {
        assert_eq!(replies[i]["result"]["isError"], true);
        assert!(
            replies[i]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("CS-SEC-001")
        );
    }
    assert!(!outside.join(".comic-sol.lock").exists());
    assert_eq!(fs::read(doc).unwrap(), b"{}");
}

#[test]
fn unsupported_client_repair_does_not_create_config() {
    let s = Sandbox::new("unsupported-client");
    let outcome = s.invoke(
        &[
            "repair",
            "--client",
            "hermes",
            "--output-root",
            s.0.to_str().unwrap(),
        ],
        None,
        false,
    );
    assert_eq!(outcome["error"]["code"], "CS-INSTALL-002");
    assert!(!s.0.join("home/.hermes").exists());
}
