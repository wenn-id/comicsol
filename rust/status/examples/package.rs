// Offline candidate assembler. Only package an adjacent, already-built release executable.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, process::Command};
fn hash(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}
fn main() {
    let target = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => "windows-x86_64",
        ("linux", "x86_64") => "linux-x86_64",
        ("macos", "aarch64") => "macos-arm64",
        _ => panic!("unsupported release platform"),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe = format!("comic-sol{}", env::consts::EXE_SUFFIX);
    let here = env::current_exe().unwrap();
    let release = here.parent().unwrap().parent().unwrap();
    assert_eq!(release.file_name().unwrap(), "release");
    let source = release.join(&exe);
    let version = env!("COMIC_SOL_VERSION");
    let output = Command::new(&source).arg("--version").output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        format!("comic-sol {version}")
    );
    let dest = env::current_dir()
        .unwrap()
        .join(env::args_os().nth(1).expect("new output directory"));
    fs::create_dir(&dest).expect("output must not exist");
    let stage = dest.join("comic-sol");
    fs::create_dir(&stage).unwrap();
    fs::copy(&source, stage.join(&exe)).unwrap();
    fs::copy(root.join("../../LICENSE"), stage.join("LICENSE")).unwrap();
    fs::write(stage.join("NOTICE.md"), notices(root)).unwrap();
    for name in ["install.sh", "install.ps1"] {
        fs::copy(root.join("../../installers").join(name), dest.join(name)).unwrap();
    }
    let lock: toml::Value = toml::from_str(include_str!("../Cargo.lock")).unwrap();
    let mut components:Vec<Value>=lock["package"].as_array().unwrap().iter().filter(|dep|dep.get("checksum").is_some()).map(|dep|{
 let name=dep["name"].as_str().unwrap();let v=dep["version"].as_str().unwrap();
 json!({"type":"library","scope":"optional","name":name,"version":v,"purl":format!("pkg:cargo/{name}@{v}"),"hashes":[{"alg":"SHA-256","content":dep["checksum"].as_str().unwrap()}]})
 }).collect();
    let codecs = include_str!("../../../requirements/locks/native-raster.cmake");
    for (prefix, name, v) in [
        ("FREETYPE", "freetype", "2.14.3"),
        ("JPEG", "libjpeg-turbo", "3.2.0"),
        ("PILLOW", "Pillow drawing sources", "13.0.0"),
        ("ARCHIVE_ZLIB", "zlib", "1.3.1"),
        ("HARFBUZZ", "harfbuzz", "14.5.0"),
        ("ZLIB", "zlib-ng", "2.3.3"),
    ] {
        if (prefix == "ZLIB" && cfg!(target_os = "linux"))
            || (prefix == "HARFBUZZ" && !cfg!(target_os = "linux"))
        {
            continue;
        }
        let sha = codecs
            .lines()
            .find_map(|line| line.strip_prefix(&format!("set({prefix}_SHA ")))
            .unwrap()
            .trim_end_matches(')');
        assert_eq!(sha.len(), 64);
        assert!(
            codecs
                .lines()
                .any(|l| l.starts_with(&format!("set({prefix}_ARCHIVE ")) && l.contains(v))
        );
        components.push(json!({"type":"library","name":name,"version":v,"hashes":[{"alg":"SHA-256","content":sha}]}));
    }
    if cfg!(target_os = "linux") {
        for name in ["libz.so.1", "libstdc++.so.6", "libfribidi.so.0"] {
            components.push(json!({"type":"library","name":name,"scope":if name=="libfribidi.so.0"{"optional"}else{"required"}}));
        }
    }
    let binary_hash = hash(&stage.join(&exe));
    let sbom = json!({"bomFormat":"CycloneDX","specVersion":"1.6","version":1,"metadata":{"component":{"type":"application","name":"comic-sol","version":version,"hashes":[{"alg":"SHA-256","content":binary_hash}],"properties":[{"name":"comic-sol:platform","value":target},{"name":"comic-sol:inventory","value":"Cargo lock including target-specific dependencies and native input archives"}]}},"components":components});
    fs::write(
        stage.join("sbom.cdx.json"),
        serde_json::to_vec_pretty(&sbom).unwrap(),
    )
    .unwrap();
    let archive = format!("comic-sol-{version}-{target}.zip");
    let cmake = env::var_os("COMIC_SOL_CMAKE").unwrap_or_else(|| "cmake".into());
    // A private Git tree gives stable entry order and modes without recording
    // the build machine's UID, atime or ctime in libarchive extra fields.
    // No tags, commits, remotes, or changes to the checkout's index.
    let pack = dest.join(".pack");
    fs::create_dir(&pack).unwrap();
    let git = |args: &[&str]| {
        let mut cmd = Command::new("git");
        for (key, _) in env::vars_os() {
            if key
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                cmd.env_remove(key);
            }
        }
        let out = cmd
            .current_dir(&dest)
            .env("TZ", "UTC")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "--git-dir=.pack",
                "--work-tree=.",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .expect("Git 2.38+");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "--quiet", "--template="]);
    git(&[
        "add",
        "-f",
        "--",
        "comic-sol/LICENSE",
        "comic-sol/NOTICE.md",
        "comic-sol/sbom.cdx.json",
        &format!("comic-sol/{exe}"),
    ]);
    git(&["update-index", "--chmod=+x", &format!("comic-sol/{exe}")]);
    let tree = git(&["write-tree"]);
    git(&[
        "archive",
        "--format=zip",
        "--mtime=2000-01-01T00:00:00Z",
        &format!("--output={archive}"),
        &tree,
    ]);
    fs::remove_dir_all(pack).unwrap();
    let unpack = dest.join("unpacked");
    fs::create_dir(&unpack).unwrap();
    assert!(
        Command::new(cmake)
            .current_dir(&unpack)
            .args(["-E", "tar", "xf"])
            .arg(dest.join(&archive))
            .status()
            .unwrap()
            .success()
    );
    for name in [exe.as_str(), "LICENSE", "NOTICE.md", "sbom.cdx.json"] {
        assert_eq!(
            hash(&stage.join(name)),
            hash(&unpack.join("comic-sol").join(name))
        );
    }
    let mut sums = String::new();
    for name in [&archive[..], "install.sh", "install.ps1"] {
        sums.push_str(&format!("{}  {name}\n", hash(&dest.join(name))));
    }
    fs::write(dest.join("SHA256SUMS"), sums).unwrap();
    println!("Unsigned candidate {archive}");
}

// Collect notices from the same verified source trees used for this build.
fn notices(root: &Path) -> String {
    let mut text = fs::read_to_string(root.join("native/NOTICE.md")).unwrap();
    let mut append = |label: &str, path: &Path| {
        let body = fs::read_to_string(path).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert!(!body.trim().is_empty());
        text.push_str(&format!("\n## {label}\n\n{body}\n"));
    };
    for font in ["OFL-ComicNeue.txt", "OFL-NotoSans.txt"] {
        append(font, &root.join("../../assets/fonts").join(font));
    }
    let build = Path::new(env!("OUT_DIR")).join("native");
    let mut files = vec![
        "jpeg-prefix/src/jpeg/LICENSE.md",
        "jpeg-prefix/src/jpeg/README.ijg",
        "freetype-prefix/src/freetype/docs/FTL.TXT",
        "pillow/LICENSE",
        "archive-zlib/LICENSE",
    ];
    if cfg!(target_os = "linux") {
        files.extend([
            "harfbuzz-prefix/src/harfbuzz/COPYING",
            "pillow/src/thirdparty/raqm/COPYING",
        ]);
    } else {
        files.push("zlib-prefix/src/zlib/LICENSE.md");
    }
    for file in files {
        append(file, &build.join(file));
    }
    let out = Command::new(env!("CARGO"))
        .current_dir(root)
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--filter-platform",
            env!("COMIC_SOL_TARGET"),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let metadata: Value = serde_json::from_slice(&out.stdout).unwrap();
    let mut crates = std::collections::BTreeMap::new();
    for p in metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["source"].is_string())
    {
        let dir = Path::new(p["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap();
        let name = format!(
            "{} {}",
            p["name"].as_str().unwrap(),
            p["version"].as_str().unwrap()
        );
        let mut found = false;
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            let file = path.file_name().unwrap().to_string_lossy();
            if path.is_file()
                && ["LICENSE", "COPYING", "NOTICE"]
                    .iter()
                    .any(|prefix| file.to_ascii_uppercase().starts_with(prefix))
            {
                crates.insert(format!("{name} / {file}"), path);
                found = true;
            }
        }
        assert!(found, "missing license for {name}");
    }
    assert!(!crates.is_empty());
    for (label, path) in crates {
        append(&label, &path);
    }
    text
}
