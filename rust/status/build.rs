use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn embed_skill() {
    let root = Path::new("../../skills/comic-sol");
    let mut work = vec![root.to_owned()];
    let mut files = Vec::new();

    while let Some(directory) = work.pop() {
        println!("cargo:rerun-if-changed={}", directory.display());
        for entry in fs::read_dir(directory).expect("canonical Comic Sol Skill") {
            let entry = entry.expect("Skill member");
            let name = entry.file_name();
            let name = name.to_str().expect("portable Skill member");
            if name == "__pycache__" || name.ends_with(".pyc") || name.ends_with(".pyo") {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type().expect("Skill member type");
            if kind.is_dir() {
                work.push(path);
            } else {
                assert!(
                    kind.is_file(),
                    "canonical Skill member must be a regular file"
                );
                let relative = path
                    .strip_prefix(root)
                    .expect("Skill member")
                    .components()
                    .map(|part| part.as_os_str().to_str().expect("Skill path"))
                    .collect::<Vec<_>>()
                    .join("/");
                assert!(
                    !relative.ends_with(".py"),
                    "Forbidden script in Agent Skill bundle: {relative}"
                );
                files.push((
                    relative,
                    fs::canonicalize(path).expect("absolute Skill member"),
                ));
            }
        }
    }
    files.sort_unstable();
    let mut output = String::from("&[\n");
    for (relative, source) in files {
        output.push_str(&format!(
            "({relative:?}, include_bytes!({:?})),\n",
            source.to_str().expect("Skill source path")
        ));
    }
    output.push_str("]\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("skill.rs"),
        output,
    )
    .expect("write embedded Skill inventory");
}

fn build_raster() {
    println!("cargo:rerun-if-changed=native");
    println!("cargo:rerun-if-changed=../../requirements/locks/native-raster.cmake");
    for key in [
        "COMIC_SOL_CMAKE",
        "COMIC_SOL_CODEC_ARCHIVES",
        "CMAKE_GENERATOR",
        "CMAKE_MAKE_PROGRAM",
        "CMAKE_TOOLCHAIN_FILE",
    ] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("native");
    let cmake = env::var_os("COMIC_SOL_CMAKE").unwrap_or_else(|| "cmake".into());
    let mut configure = Command::new(&cmake);
    configure
        .args(["-S", "native", "-B"])
        .arg(&dir)
        .arg("-DCMAKE_BUILD_TYPE=Release");
    for key in [
        "COMIC_SOL_CODEC_ARCHIVES",
        "CMAKE_MAKE_PROGRAM",
        "CMAKE_TOOLCHAIN_FILE",
    ] {
        if let Ok(value) = env::var(key) {
            configure.arg(format!("-D{key}={value}"));
        }
    }
    assert!(
        configure
            .status()
            .expect("run CMake for raster codecs")
            .success(),
        "configure native raster codecs"
    );
    assert!(
        Command::new(cmake)
            .arg("--build")
            .arg(&dir)
            .args(["--config", "Release", "--target", "comic_sol_raster"])
            .status()
            .expect("build native raster codecs with CMake")
            .success(),
        "build native raster codecs"
    );
    println!(
        "cargo:rustc-link-search=native={}",
        dir.join("codecs/lib").display()
    );
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let linux = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    println!("cargo:rustc-link-lib=static=comic_sol_raster");
    if linux {
        println!("cargo:rustc-link-lib=static=harfbuzz");
        println!("cargo:rustc-link-lib=stdc++");
        println!("cargo:rustc-link-lib=dl");
    }
    for lib in ["freetype", if msvc { "jpeg-static" } else { "jpeg" }] {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    if linux {
        // Bind to the same system zlib SONAME as the Linux Pillow wheel.
        println!("cargo:rustc-link-lib=dylib:+verbatim=libz.so.1");
    } else {
        println!(
            "cargo:rustc-link-lib=static={}",
            if msvc { "zlibstatic" } else { "z" }
        );
    }
}

fn main() {
    println!(
        "cargo:rustc-env=COMIC_SOL_TARGET={}",
        env::var("TARGET").unwrap()
    );
    build_raster();
    embed_skill();
    println!("cargo:rustc-env=COMIC_SOL_VERSION=2.0.0rc6");
    generate_workflow();
}

fn generate_workflow() {
    println!("cargo:rerun-if-changed=../../workflow/main.blood");
    println!("cargo:rerun-if-changed=../../workflow/package.blood");
    println!("cargo:rerun-if-env-changed=BLOOD");
    let workflow = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("workflow");
    fs::create_dir_all(&workflow).unwrap();
    for file in ["main.blood", "package.blood"] {
        fs::copy(Path::new("../../workflow").join(file), workflow.join(file)).unwrap();
    }
    let compiler = env::var_os("BLOOD")
        .map(|path| {
            if Path::new(&path).components().count() > 1 {
                std::path::absolute(path).unwrap()
            } else {
                PathBuf::from(path)
            }
        })
        .unwrap_or_else(|| PathBuf::from("blood"));
    let result = Command::new(compiler)
        .current_dir(workflow)
        .args(["run", "--offline"])
        .output()
        .expect("install Blood 0.0.26 and Clang 16+");
    assert!(
        result.status.success(),
        "workflow failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let table = String::from_utf8(result.stdout).expect("workflow UTF-8");
    let mut stages = String::from("const STAGES: &[Definition] = &[\n");
    let mut names = std::collections::HashSet::new();
    let mut owners = std::collections::HashSet::new();
    let mut local_started = false;
    for line in table.lines() {
        let fields: Vec<_> = line.split('|').collect();
        let [name, rewind, complete, action, keys] = fields[..] else {
            panic!("invalid workflow record")
        };
        assert!(names.insert(name) && !name.is_empty());
        assert!(!rewind.is_empty() && !complete.is_empty() && rewind != complete);
        assert!(
            !(local_started && action == "agent"),
            "agent after local finalization"
        );
        local_started |= action == "finalize";
        let runner = match action {
            "agent" => None,
            "finalize" => Some("finalize"),
            _ => panic!("unknown workflow action"),
        };
        assert!(!keys.ends_with(','), "trailing comma in invalidation keys");
        let artifacts: Vec<_> = keys.split_terminator(',').collect();
        for key in &artifacts {
            assert!(
                !key.is_empty() && owners.insert(*key),
                "invalid or duplicate invalidation key"
            );
        }
        stages.push_str(&format!("Definition {{name:{name:?},rewind:{rewind:?},complete:{complete:?},runner:{runner:?},artifacts:&{artifacts:?}}},\n"));
    }
    assert_eq!(names.len(), 6);
    assert!(
        [
            "planning",
            "storyboard",
            "generation",
            "lettering",
            "composition",
            "export"
        ]
        .iter()
        .all(|stage| names.contains(stage))
    );
    stages.push_str("];\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("resume_stages.rs"),
        stages,
    )
    .unwrap();
}
