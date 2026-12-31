// Replay only the two reviewed pages from the pinned legacy repository.
// This tool never opens, rewrites or updates an existing user project.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, process::Command};

const BASE: &str = "62fbec6d242e6aca2f2fab8a74450ad79a38e8c0";
fn main() {
    let mut args = env::args_os().skip(1);
    let repo = args.next().expect("checkout containing legacy commit");
    let dir = env::current_dir()
        .unwrap()
        .join(args.next().expect("new directory"));
    assert!(args.next().is_none());
    let exe = env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("comic-sol{}", env::consts::EXE_SUFFIX));
    let source = |name: &str| {
        let blob = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "cat-file",
                "blob",
                &format!("{BASE}:samples/sunlight-courier/{name}"),
            ])
            .output()
            .unwrap();
        assert!(blob.status.success(), "unavailable source {name}");
        blob.stdout
    };
    fs::create_dir(&dir).expect("destination must be new");
    for sub in [
        "source",
        "plan",
        "prompts/panels",
        "logs",
        "qa/pages",
        "qa/panels",
        "panels/raw",
        "panels/clean",
        "references/characters",
        "pages",
        "exports",
        "cache",
    ] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    for file in [
        "project.json",
        "exports/sunlight-courier.pdf",
        "qa/report.md",
        "source/input.txt",
        "source/request.json",
        "plan/storyboard.json",
        "plan/character-bible.json",
        "plan/story-plan.json",
        "references/characters/mira.png",
        "logs/events.jsonl",
        "logs/stage-cache.json",
    ] {
        fs::write(dir.join(file), source(file)).unwrap();
    }
    for id in ["p01-01", "p01-02", "p02-01", "p02-02"] {
        fs::create_dir(dir.join("panels").join(id)).unwrap();
        for name in [
            format!("panels/{id}/normalization.json"),
            format!("qa/panels/{id}.json"),
            format!("prompts/panels/{id}.txt"),
        ] {
            fs::write(dir.join(&name), source(&name)).unwrap();
        }
        let clean = source(&format!("panels/{id}/clean.png"));
        for name in [
            format!("panels/{id}/clean.png"),
            format!("panels/clean/{id}.png"),
            format!("panels/raw/{id}.png"),
        ] {
            fs::write(dir.join(name), &clean).unwrap();
        }
    }
    let run = |command: &[&str], flags: &[&str]| {
        let response = Command::new(&exe)
            .arg("--json")
            .args(command)
            .arg(&dir)
            .args(flags)
            .output()
            .unwrap();
        let envelope: Value = serde_json::from_slice(&response.stdout).unwrap();
        assert!(
            response.status.success() && envelope["ok"] == true,
            "{envelope}"
        );
    };
    run(&["validate"], &["--stage", "panels"]);
    run(&["skill", "letter"], &[]);
    run(&["skill", "compose"], &["--all"]);
    let hash = |path: &Path| format!("{:x}", Sha256::digest(fs::read(path).unwrap()));
    let reviews = [
        include_bytes!("../tests/sunlight/page-001.json").as_slice(),
        include_bytes!("../tests/sunlight/page-002.json").as_slice(),
    ];
    for (i, bytes) in reviews.iter().enumerate() {
        let qa: Value = serde_json::from_slice(bytes).unwrap();
        let page = format!("pages/page-{:03}.png", i + 1);
        assert_eq!(qa["bindings"]["page_path"], page);
        assert_eq!(
            qa["bindings"]["page_sha256"],
            hash(&dir.join(page)),
            "Different raster. Stop for fresh page review."
        );
    }
    for (i, bytes) in reviews.iter().enumerate() {
        fs::write(dir.join(format!("qa/pages/page-{:03}.json", i + 1)), bytes).unwrap();
    }
    run(&["validate"], &["--stage", "export-ready"]);
    run(&["skill", "export"], &[]);
    run(&["skill", "render-report"], &[]);
    run(&["validate"], &["--stage", "final"]);
    let pdf = dir.join("exports/sunlight-courier.pdf");
    let verification: Value =
        serde_json::from_slice(&fs::read(dir.join("exports/pdf-verification.json")).unwrap())
            .unwrap();
    assert_eq!(verification["page_count"], 2);
    assert_eq!(verification["pdf_sha256"], hash(&pdf));
    assert_eq!(
        hash(&pdf),
        "fddf462b5e6021222cfd2f0ea1715622fee938c684a931a52fbf7022bc1d3ea5"
    );
    println!("Verified two pages. PDF SHA-256 {}", hash(&pdf));
}
