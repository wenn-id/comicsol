// Compare process startup plus validated CLI operations and rendering on fresh projects.
use serde_json::{Value, json};
use std::{env, fs, path::Path, process::Command, time::Instant};

fn run(exe: &Path, args: &[&str]) -> (Value, u128) {
    let t = Instant::now();
    let output = Command::new(exe).arg("--json").args(args).output().unwrap();
    let elapsed = t.elapsed().as_micros();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success() && result["ok"] == true, "{result}");
    (result, elapsed)
}

fn bench_render(exe: &Path, root: &Path) -> Value {
    let work = root.join("render-bench");
    fs::create_dir(&work).unwrap();
    let (init, _) = run(
        exe,
        &[
            "init",
            "--title",
            "Render Bench",
            "--starter",
            "minimal-one-page",
            "--output-root",
            work.to_str().unwrap(),
            "--image-capability-status",
            "available",
            "--image-capability-name",
            "agent-image-generation",
        ],
    );
    let id = init["data"]["project_id"].as_str().unwrap();
    let project = work.join(id);
    let p = project.to_str().unwrap();

    let board: Value =
        serde_json::from_slice(&fs::read(project.join("plan/storyboard.json")).unwrap()).unwrap();
    let rect = &board["pages"][0]["panels"][0]["rect"];
    let w = rect["width"].as_u64().unwrap() as u32;
    let h = rect["height"].as_u64().unwrap() as u32;

    let pixel = image::Rgb([32u8, 64, 96]);
    for rel in ["references/characters/ilya.png", "panels/raw/p01-01.png"] {
        let dest = project.join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        image::RgbImage::from_pixel(w, h, pixel).save(dest).unwrap();
    }
    let (_, normalize_us) = run(
        exe,
        &[
            "skill",
            "normalize-panel",
            p,
            "--panel",
            "p01-01",
            "--source",
            "panels/raw/p01-01.png",
            "--width",
            &w.to_string(),
            "--height",
            &h.to_string(),
            "--mode",
            "exact",
        ],
    );
    let (_, letter_us) = run(exe, &["skill", "letter", p]);
    let (_, compose_us) = run(exe, &["skill", "compose", p, "--all"]);
    let (_, page_qa_ctx_us) = run(
        exe,
        &["skill", "page-quality", p, "--context", "--page", "1"],
    );
    let _ = fs::remove_dir_all(work);
    json!({
        "normalize_us": normalize_us,
        "letter_us": letter_us,
        "compose_us": compose_us,
        "page_qa_deterministic_us": page_qa_ctx_us,
    })
}

fn main() {
    let local = |path: &Path| {
        if cfg!(windows) {
            std::path::absolute(path).unwrap()
        } else {
            path.canonicalize().unwrap()
        }
    };
    let binaries: Vec<_> = env::args_os()
        .skip(1)
        .map(|p| local(Path::new(&p)))
        .collect();
    assert!(
        (1..=2).contains(&binaries.len()),
        "pass a candidate CLI and optionally a reference CLI"
    );
    let root = local(&env::temp_dir()).join(format!("comic-sol-bench-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut samples = vec![vec![Vec::new(); 4]; binaries.len()];
    for iteration in 0..12 {
        for offset in 0..binaries.len() {
            let index = (iteration + offset) % binaries.len();
            let exe = &binaries[index];
            let work = root.join(format!("{index}-{iteration}"));
            fs::create_dir(&work).unwrap();
            let (init, create) = run(
                exe,
                &[
                    "init",
                    "--title",
                    "Bench",
                    "--starter",
                    "minimal-one-page",
                    "--output-root",
                    work.to_str().unwrap(),
                ],
            );
            let id = init["data"]["project_id"].as_str().unwrap();
            assert_eq!(id, "bench");
            let project = work.join(id);
            let p = project.to_str().unwrap();
            let (status, read) = run(exe, &["status", p]);
            assert_eq!(status["data"]["status"], "STORYBOARDED");
            let (issues, validate) = run(exe, &["validate", p, "--stage", "storyboard"]);
            assert_eq!(issues["data"], json!([]));
            let (next, resume) = run(exe, &["resume", p]);
            assert_eq!(next["data"]["next_action"]["agent_required"], "generation");
            if iteration >= 2 {
                for (bucket, time) in samples[index]
                    .iter_mut()
                    .zip([create, read, validate, resume])
                {
                    bucket.push(time);
                }
            }
        }
    }
    let render_metrics = bench_render(&binaries[0], &root);
    fs::remove_dir_all(root).unwrap();
    let mut output = vec![];
    for (index, mut groups) in samples.into_iter().enumerate() {
        let mut row = json!({"role": if index == 0 { "candidate" } else { "reference" }});
        for (name, times) in ["init", "status", "validate", "resume"]
            .into_iter()
            .zip(&mut groups)
        {
            times.sort_unstable();
            row[name] = json!({"median_us": (times[4] + times[5]) / 2, "samples_us": times});
        }
        if index == 0 {
            row["render"] = render_metrics.clone();
        }
        output.push(row);
    }
    println!("{}", json!(output));
}
