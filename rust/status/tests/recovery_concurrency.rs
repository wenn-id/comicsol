mod common;
use common::{Sandbox, read};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::thread;

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn init_project(s: &Sandbox, title: &str) -> std::path::PathBuf {
    let init = s.ok(&[
        "init",
        "--output-root",
        s.0.to_str().unwrap(),
        "--title",
        title,
        "--starter",
        "minimal-one-page",
    ]);
    s.0.join(init["project_id"].as_str().unwrap())
}

fn quarantined_journals(tx_dir: &Path) -> Vec<String> {
    fs::read_dir(tx_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("journal.quarantined"))
        .collect()
}

#[test]
fn guarded_recovery_newest_first_quarantine_and_intervening_work() {
    let s = Sandbox::new("recovery-guard");
    let project = init_project(&s, "Recovery Guard");
    let p = project.to_str().unwrap();

    // Case 1 (tx 1, older): Intervening newer work (target matches neither backup nor staged) ->
    // must NOT clobber, must quarantine journal.json!
    let target = project.join("plan/note.txt");
    fs::write(&target, b"intervening-newer-state").unwrap();
    let tx_old = project.join("logs/transactions/1");
    fs::create_dir_all(&tx_old).unwrap();
    fs::write(tx_old.join("backup-0.bin"), b"old-backup").unwrap();
    fs::write(tx_old.join("staged-0.bin"), b"staged-v1").unwrap();
    let j_intervening = json!({
        "schema_version": "1.0",
        "operation": "test-intervening",
        "phase": "publishing",
        "targets": [{
            "path": "plan/note.txt",
            "backup": "logs/transactions/1/backup-0.bin",
            "backup_sha256": sha256(b"old-backup"),
            "staged": "logs/transactions/1/staged-0.bin",
            "staged_sha256": sha256(b"staged-v1"),
        }]
    });
    fs::write(
        tx_old.join("journal.json"),
        serde_json::to_vec_pretty(&j_intervening).unwrap(),
    )
    .unwrap();

    // Case 2 (tx 2, newer): Valid journal on another file -> must roll back cleanly newest-first
    // even while older tx 1 fails guard and gets quarantined!
    let other = project.join("plan/other.txt");
    fs::write(&other, b"partially-applied").unwrap();
    let tx_new = project.join("logs/transactions/2");
    fs::create_dir_all(&tx_new).unwrap();
    fs::write(tx_new.join("backup-0.bin"), b"original-other").unwrap();
    fs::write(tx_new.join("staged-0.bin"), b"partially-applied").unwrap();
    let j_valid = json!({
        "schema_version": "1.0",
        "operation": "test-valid",
        "phase": "publishing",
        "targets": [{
            "path": "plan/other.txt",
            "backup": "logs/transactions/2/backup-0.bin",
            "backup_sha256": sha256(b"original-other"),
            "staged": "logs/transactions/2/staged-0.bin",
            "staged_sha256": sha256(b"partially-applied"),
        }]
    });
    fs::write(
        tx_new.join("journal.json"),
        serde_json::to_vec_pretty(&j_valid).unwrap(),
    )
    .unwrap();

    // First `status` runs recovery: rolls back tx 2, quarantines tx 1, and reports the quarantine error.
    let first = s.invoke(&["status", p], None, false);
    assert_eq!(first["error"]["code"], "CS-PROJ-001");

    // Newer valid transaction rolled back cleanly and its directory was removed.
    assert_eq!(fs::read(&other).unwrap(), b"original-other");
    assert!(!tx_new.exists());

    // Older transaction with intervening newer work preserved newer bytes and quarantined its journal.
    assert_eq!(fs::read(&target).unwrap(), b"intervening-newer-state");
    assert!(!tx_old.join("journal.json").exists());
    assert_eq!(quarantined_journals(&tx_old).len(), 1);

    // Subsequent `status` succeeds now that the unsafe journal is quarantined.
    let status = s.ok(&["status", p]);
    assert_eq!(status["status"], "STORYBOARDED");
}

#[test]
fn damaged_backup_append_mismatch_and_traversal_are_quarantined_without_damage() {
    let s = Sandbox::new("recovery-quarantine");
    let project = init_project(&s, "Quarantine Cases");
    let p = project.to_str().unwrap();

    // 1. Damaged backup digest -> quarantine, do not corrupt target.
    let target = project.join("plan/damaged.txt");
    fs::write(&target, b"staged-bytes").unwrap();
    let tx1 = project.join("logs/transactions/10");
    fs::create_dir_all(&tx1).unwrap();
    fs::write(tx1.join("backup-0.bin"), b"corrupted-backup").unwrap();
    fs::write(tx1.join("staged-0.bin"), b"staged-bytes").unwrap();
    fs::write(
        tx1.join("journal.json"),
        serde_json::to_vec(&json!({
            "schema_version": "1.0",
            "operation": "damaged-backup",
            "phase": "publishing",
            "targets": [{
                "path": "plan/damaged.txt",
                "backup": "logs/transactions/10/backup-0.bin",
                "backup_sha256": sha256(b"real-backup"),
                "staged": "logs/transactions/10/staged-0.bin",
                "staged_sha256": sha256(b"staged-bytes"),
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // 2. Append entry with non-matching suffix -> quarantine, keep file intact.
    let events = project.join("logs/append-test.jsonl");
    fs::write(&events, b"{\"line\":1}\n{\"different\":2}\n").unwrap();
    let tx2 = project.join("logs/transactions/11");
    fs::create_dir_all(&tx2).unwrap();
    fs::write(
        tx2.join("journal.json"),
        serde_json::to_vec(&json!({
            "schema_version": "1.0",
            "operation": "append-mismatch",
            "phase": "publishing",
            "targets": [{
                "operation": "append",
                "path": "logs/append-test.jsonl",
                "original_exists": true,
                "original_size": 11,
                "repair_size": 11,
                "original_tail": "",
                "payload": "eyJleHBlY3RlZCI6Mn0K",
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // 3. Crafted traversal entry -> quarantine without touching outside file.
    let outside = s.0.join("outside-secret.txt");
    fs::write(&outside, b"must-not-change").unwrap();
    let tx3 = project.join("logs/transactions/12");
    fs::create_dir_all(&tx3).unwrap();
    fs::write(tx3.join("backup-0.bin"), b"pwned").unwrap();
    fs::write(tx3.join("staged-0.bin"), b"must-not-change").unwrap();
    fs::write(
        tx3.join("journal.json"),
        serde_json::to_vec(&json!({
            "schema_version": "1.0",
            "operation": "traversal",
            "phase": "publishing",
            "targets": [{
                "path": "../outside-secret.txt",
                "backup": "logs/transactions/12/backup-0.bin",
                "backup_sha256": sha256(b"pwned"),
                "staged": "logs/transactions/12/staged-0.bin",
                "staged_sha256": sha256(b"must-not-change"),
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // 4. Malformed JSON journal -> quarantine.
    let tx4 = project.join("logs/transactions/13");
    fs::create_dir_all(&tx4).unwrap();
    fs::write(tx4.join("journal.json"), b"{not valid json").unwrap();

    // Recovery reports error while quarantining all four unsafe journals best-effort.
    let first = s.invoke(&["status", p], None, false);
    assert!(matches!(
        first["error"]["code"].as_str(),
        Some("CS-PROJ-001" | "CS-SEC-001")
    ));
    assert_eq!(fs::read(&target).unwrap(), b"staged-bytes");
    assert_eq!(
        fs::read(&events).unwrap(),
        b"{\"line\":1}\n{\"different\":2}\n"
    );
    assert_eq!(fs::read(&outside).unwrap(), b"must-not-change");
    for tx in [&tx1, &tx2, &tx3, &tx4] {
        assert!(
            !tx.join("journal.json").exists(),
            "tx {tx:?} was not quarantined"
        );
        assert_eq!(quarantined_journals(tx).len(), 1);
    }

    // Subsequent status succeeds with project intact.
    let status = s.ok(&["status", p]);
    assert_eq!(status["status"], "STORYBOARDED");
}

#[test]
fn handoff_export_recovers_pending_journals_and_rejects_quarantine() {
    let s = Sandbox::new("recovery-handoff");
    let project = init_project(&s, "Handoff Recovery");
    let p = project.to_str().unwrap();

    fs::write(
        project.join("prompts/references/ilya.txt"),
        "Ilya turnaround.",
    )
    .unwrap();
    fs::write(project.join("prompts/panels/p01-01.txt"), "Panel one.").unwrap();
    s.ok(&[
        "skill",
        "character-identity",
        p,
        "--derive",
        "--allow-missing-references",
    ]);
    s.ok(&["handoff", "prepare", p]);

    // Plant a recoverable create journal that wrote a scratch file.
    let scratch = project.join("plan/scratch.txt");
    fs::write(&scratch, b"dirty").unwrap();
    let tx_ok = project.join("logs/transactions/20");
    fs::create_dir_all(&tx_ok).unwrap();
    fs::write(tx_ok.join("staged-0.bin"), b"dirty").unwrap();
    fs::write(
        tx_ok.join("journal.json"),
        serde_json::to_vec(&json!({
            "schema_version": "1.0",
            "operation": "create-scratch",
            "phase": "publishing",
            "targets": [{
                "path": "plan/scratch.txt",
                "backup": null,
                "backup_sha256": null,
                "staged": "logs/transactions/20/staged-0.bin",
                "staged_sha256": sha256(b"dirty"),
            }]
        }))
        .unwrap(),
    )
    .unwrap();

    // `handoff inspect` must recover before snapshotting.
    let inspect = s.ok(&["handoff", "inspect", p]);
    assert_eq!(inspect["prepared"], true);
    assert!(!scratch.exists());
    assert!(!tx_ok.exists());

    // Now plant a quarantined journal -> `handoff export` must refuse strictly!
    let tx_bad = project.join("logs/transactions/21");
    fs::create_dir_all(&tx_bad).unwrap();
    fs::write(tx_bad.join("journal.quarantined.json"), b"{}").unwrap();

    let archive = s.0.join("blocked.comic-sol-handoff");
    let failed = s.invoke(
        &[
            "handoff",
            "export",
            p,
            "--output",
            archive.to_str().unwrap(),
        ],
        None,
        false,
    );
    assert_eq!(failed["error"]["code"], "CS-HANDOFF-002");
    assert!(!archive.exists());

    // Clean quarantine -> export succeeds.
    fs::remove_dir_all(&tx_bad).unwrap();
    let exported = s.ok(&[
        "handoff",
        "export",
        p,
        "--output",
        archive.to_str().unwrap(),
    ]);
    assert_eq!(
        exported["project_id"],
        read(project.join("project.json"))["project_id"]
    );
    assert!(archive.is_file());
}

#[test]
fn concurrent_cli_processes_serialize_cleanly_without_corruption() {
    let s = Sandbox::new("concurrency");
    let project = init_project(&s, "Concurrent");
    let p = project.to_str().unwrap().to_owned();
    let exe = std::env::var_os("COMIC_SOL_NATIVE_TEST_EXE")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_comic-sol").into());
    let home = s.0.join("home");

    let mut handles = Vec::new();
    for i in 0..9 {
        let p = p.clone();
        let exe = exe.clone();
        let home = home.clone();
        handles.push(thread::spawn(move || {
            let args: Vec<&str> = if i % 3 == 2 {
                vec!["--json", "skill", "record-stage", &p, "planning"]
            } else if i % 3 == 0 {
                vec!["--json", "status", &p]
            } else {
                vec!["--json", "validate", &p, "--stage", "storyboard"]
            };
            let out = std::process::Command::new(&exe)
                .args(&args)
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "worker {i} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            let body: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(body["ok"], true, "worker {i}: {body}");
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let final_issues = s.ok(&["validate", &p, "--stage", "storyboard"]);
    assert_eq!(final_issues, json!([]));
}
