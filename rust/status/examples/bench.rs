// Compare process startup plus the same validated CLI operation on fresh projects.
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
fn main() {
    let binaries: Vec<_> = env::args_os()
        .skip(1)
        .map(|p| Path::new(&p).canonicalize().unwrap())
        .collect();
    assert!(
        (1..=2).contains(&binaries.len()),
        "pass a candidate CLI and optionally a reference CLI"
    );
    let root = env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("comic-sol-bench-{}", std::process::id()));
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
    fs::remove_dir_all(root).unwrap();
    let mut output = vec![];
    for (index, mut groups) in samples.into_iter().enumerate() {
        let mut row = json!({"role":if index==0{"candidate"}else{"reference"}});
        for (name, times) in ["init", "status", "validate", "resume"]
            .into_iter()
            .zip(&mut groups)
        {
            times.sort_unstable();
            row[name] = json!({"median_us":(times[4]+times[5])/2,"samples_us":times});
        }
        output.push(row);
    }
    println!("{}", json!(output));
}
