// Offline candidate assembler. Only package an adjacent, already-built release executable.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::{env, fs, path::Path, process::Command};

fn hash(path: &Path) -> String {
    format!("{:x}", Sha256::digest(fs::read(path).unwrap()))
}

fn deterministic_uuid_urn(seed: &str) -> String {
    let digest = Sha256::digest(seed.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // RFC 9562 UUIDv8 (deterministic custom hash) with standard variant bits (10xx).
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "urn:uuid:{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

fn tool_version(program: &str, args: &[&str]) -> String {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|text| {
            text.lines()
                .next()
                .and_then(|line| {
                    line.split_whitespace()
                        .find(|tok| tok.chars().next().is_some_and(|c| c.is_ascii_digit()))
                })
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "unknown".into())
}

fn cargo_metadata_for_platform(root: &Path) -> Value {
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
    serde_json::from_slice(&out.stdout).unwrap()
}

fn validate_cyclonedx(sbom: &Value, root_ref: &str) {
    assert_eq!(sbom["bomFormat"], "CycloneDX");
    assert_eq!(sbom["specVersion"], "1.6");
    let serial = sbom["serialNumber"].as_str().unwrap();
    assert!(serial.starts_with("urn:uuid:") && serial.len() == 45);
    assert_eq!(sbom["metadata"]["component"]["bom-ref"], root_ref);
    assert!(
        sbom["metadata"]["component"]["licenses"]
            .as_array()
            .is_some_and(|l| !l.is_empty())
    );
    assert!(
        sbom["metadata"]["tools"]["components"]
            .as_array()
            .is_some_and(|t| t.len() >= 3)
    );
    let components = sbom["components"].as_array().unwrap();
    assert!(!components.is_empty());
    let mut seen_refs = BTreeSet::new();
    for comp in components {
        if comp["type"] == "library"
            && comp["version"] != "system"
            && comp["purl"]
                .as_str()
                .is_some_and(|v| v.starts_with("pkg:generic/"))
        {
            assert!(
                comp["cpe"]
                    .as_str()
                    .is_some_and(|c| c.starts_with("cpe:2.3:a:") && c.split(':').count() == 13)
            );
        }
        let bom_ref = comp["bom-ref"].as_str().expect("component bom-ref");
        assert!(
            seen_refs.insert(bom_ref.to_owned()),
            "duplicate bom-ref {bom_ref}"
        );
        assert!(comp["name"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(
            comp["licenses"].as_array().is_some_and(|l| !l.is_empty()),
            "missing license on {bom_ref}"
        );
    }
    let deps = sbom["dependencies"].as_array().unwrap();
    let root_dep = deps.iter().find(|d| d["ref"] == root_ref).unwrap();
    let depends_on = root_dep["dependsOn"].as_array().unwrap();
    assert_eq!(depends_on.len(), seen_refs.len());
}

fn main() {
    let (target, os_label, arch_label) = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => ("windows-x86_64", "windows", "x86_64"),
        ("linux", "x86_64") => ("linux-x86_64", "linux", "x86_64"),
        ("linux", "aarch64") => ("linux-arm64", "linux", "arm64"),
        ("macos", "aarch64") => ("macos-arm64", "macos", "arm64"),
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

    let metadata = cargo_metadata_for_platform(root);
    fs::write(stage.join("NOTICE.md"), notices(root, &metadata)).unwrap();
    for name in ["install.sh", "install.ps1"] {
        fs::copy(root.join("../../installers").join(name), dest.join(name)).unwrap();
    }

    let lock: toml::Value = toml::from_str(include_str!("../Cargo.lock")).unwrap();
    let mut checksums: BTreeMap<(String, String), String> = BTreeMap::new();
    for pkg in lock["package"].as_array().unwrap() {
        if let (Some(name), Some(ver), Some(sum)) = (
            pkg.get("name").and_then(toml::Value::as_str),
            pkg.get("version").and_then(toml::Value::as_str),
            pkg.get("checksum").and_then(toml::Value::as_str),
        ) {
            checksums.insert((name.to_owned(), ver.to_owned()), sum.to_owned());
        }
    }

    let mut components: Vec<Value> = Vec::new();
    let mut resolved_crates: Vec<(&str, &str, Option<&str>)> = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["source"].is_string())
        .map(|p| {
            (
                p["name"].as_str().unwrap(),
                p["version"].as_str().unwrap(),
                p["license"].as_str(),
            )
        })
        .collect();
    resolved_crates.sort_unstable();
    for (name, ver, license) in resolved_crates {
        let license_expr = license.expect("resolved Rust crate must declare SPDX license");
        assert!(
            !license_expr.contains("GPL") && !license_expr.contains("AGPL"),
            "unexpected copyleft Rust crate {name}@{ver}: {license_expr}"
        );
        let purl = format!("pkg:cargo/{name}@{ver}");
        let mut comp = json!({
            "bom-ref": purl,
            "type": "library",
            "scope": "required",
            "name": name,
            "version": ver,
            "purl": purl,
            "licenses": [{"expression": license_expr}],
        });
        if let Some(sum) = checksums.get(&(name.to_owned(), ver.to_owned())) {
            comp["hashes"] = json!([{"alg": "SHA-256", "content": sum}]);
        }
        components.push(comp);
    }

    let codecs = include_str!("../../../requirements/locks/native-raster.cmake");
    let native_libs: &[(&str, &str, &str, &str, Value)] = &[
        (
            "FREETYPE",
            "freetype",
            "2.14.3",
            "pkg:generic/freetype@2.14.3",
            json!([{"license": {"id": "FTL"}}]),
        ),
        (
            "JPEG",
            "libjpeg-turbo",
            "3.2.0",
            "pkg:generic/libjpeg-turbo@3.2.0",
            json!([{"expression": "IJG AND BSD-3-Clause AND Zlib"}]),
        ),
        (
            "PILLOW",
            "pillow-drawing-sources",
            "13.0.0",
            "pkg:generic/pillow-drawing-sources@13.0.0",
            json!([{"license": {"id": "MIT-CMU"}}]),
        ),
        (
            "ARCHIVE_ZLIB",
            "zlib",
            "1.3.1",
            "pkg:generic/zlib@1.3.1",
            json!([{"license": {"id": "Zlib"}}]),
        ),
        (
            "HARFBUZZ",
            "harfbuzz",
            "14.5.0",
            "pkg:generic/harfbuzz@14.5.0",
            json!([{"license": {"id": "MIT-Old-Style"}}]),
        ),
        (
            "ZLIB",
            "zlib-ng",
            "2.3.3",
            "pkg:generic/zlib-ng@2.3.3",
            json!([{"license": {"id": "Zlib"}}]),
        ),
    ];
    for (prefix, name, v, purl, licenses) in native_libs {
        if (*prefix == "ZLIB" && cfg!(target_os = "linux"))
            || (*prefix == "HARFBUZZ" && !cfg!(target_os = "linux"))
        {
            continue;
        }
        let product = match *prefix {
            "FREETYPE" => "freetype:freetype",
            "JPEG" => "libjpeg-turbo:libjpeg-turbo",
            "PILLOW" => "python:pillow",
            "ARCHIVE_ZLIB" => "zlib:zlib",
            "HARFBUZZ" => "harfbuzz_project:harfbuzz",
            "ZLIB" => "zlib-ng:zlib-ng",
            _ => unreachable!("missing native component identifier"),
        };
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
        components.push(json!({
            "bom-ref": purl,
            "type": "library",
            "scope": "required",
            "name": name,
            "version": v,
            "cpe":format!("cpe:2.3:a:{product}:{v}:*:*:*:*:*:*:*"),
            "purl": purl,
            "licenses": licenses,
            "hashes": [{"alg": "SHA-256", "content": sha}],
        }));
    }
    if cfg!(target_os = "linux") {
        let pillow_sha = codecs
            .lines()
            .find_map(|line| line.strip_prefix("set(PILLOW_SHA "))
            .unwrap()
            .trim_end_matches(')');
        components.push(json!({
            "bom-ref": "pkg:generic/raqm@0.11.0",
            "type": "library",
            "scope": "required",
            "name": "raqm",
            "cpe":"cpe:2.3:a:raqm_project:raqm:0.11.0:*:*:*:*:*:*:*",
            "version": "0.11.0",
            "purl": "pkg:generic/raqm@0.11.0",
            "licenses": [{"license": {"id": "MIT"}}],
            "hashes": [{"alg": "SHA-256", "content": pillow_sha}],
        }));
        components.push(json!({
            "bom-ref": "pkg:generic/pillow-fribidi-shim@13.0.0",
            "type": "library",
            "scope": "required",
            "name": "pillow-fribidi-shim",
            "cpe":"cpe:2.3:a:python:pillow:13.0.0:*:*:*:*:*:*:*",
            "version": "13.0.0",
            "purl": "pkg:generic/pillow-fribidi-shim@13.0.0",
            "licenses": [{"license": {"id": "MIT-CMU"}}],
            "hashes": [{"alg": "SHA-256", "content": pillow_sha}],
        }));
        for (name, scope, expr) in [
            ("libz.so.1", "required", "Zlib"),
            (
                "libstdc++.so.6",
                "required",
                "GPL-3.0-or-later WITH GCC-exception-3.1",
            ),
            ("libfribidi.so.0", "optional", "LGPL-2.1-or-later"),
        ] {
            components.push(json!({
                "bom-ref": format!("pkg:generic/{name}@system"),
                "type": "library",
                "scope": scope,
                "name": name,
                "version": "system",
                "purl": format!("pkg:generic/{name}@system"),
                "licenses": [{"expression": expr}],
            }));
        }
    }

    for font in [
        "ComicNeue-Regular.ttf",
        "ComicNeue-Bold.ttf",
        "NotoSans-Regular.ttf",
    ] {
        let font_path = root.join("../../assets/fonts").join(font);
        let font_sha = hash(&font_path);
        components.push(json!({
            "bom-ref": format!("pkg:generic/{font}@embedded"),
            "type": "data",
            "scope": "required",
            "name": font,
            "version": "embedded",
            "purl": format!("pkg:generic/{font}@embedded"),
            "licenses": [{"license": {"id": "OFL-1.1"}}],
            "hashes": [{"alg": "SHA-256", "content": font_sha}],
        }));
    }

    let cmake = env::var_os("COMIC_SOL_CMAKE").unwrap_or_else(|| "cmake".into());
    let cmake_str = cmake.to_string_lossy().into_owned();
    let rustc_ver = tool_version("rustc", &["--version"]);
    let cmake_ver = tool_version(&cmake_str, &["--version"]);

    let stem = format!("comic-sol-{version}-{target}");
    let archive = format!("{stem}.zip");
    let sbom_name = format!("{stem}.sbom.json");
    let metadata_name = format!("{stem}.metadata.json");
    let binary_hash = hash(&stage.join(&exe));
    let root_ref = format!("pkg:generic/comic-sol@{version}?platform={target}");
    let dep_refs: Vec<Value> = components.iter().map(|c| c["bom-ref"].clone()).collect();
    let serial = deterministic_uuid_urn(&format!("{root_ref}:{binary_hash}"));

    let sbom = json!({
        "bomFormat": "CycloneDX",
        "specVersion": "1.6",
        "serialNumber": serial,
        "version": 1,
        "metadata": {
            "component": {
                "bom-ref": root_ref,
                "type": "application",
                "name": "comic-sol",
                "version": version,
                "purl": root_ref,
                "licenses": [{"license": {"id": "MIT"}}],
                "hashes": [{"alg": "SHA-256", "content": binary_hash}],
                "properties": [
                    {"name": "comic-sol:release:artifact", "value": archive},
                    {"name": "comic-sol:release:platform", "value": os_label},
                    {"name": "comic-sol:release:architecture", "value": arch_label},
                    {"name": "comic-sol:target-triple", "value": env!("COMIC_SOL_TARGET")},
                    {"name": "comic-sol:inventory", "value": "Platform-filtered Cargo metadata, pinned native C/C++ archives, embedded OFL-1.1 fonts, and Linux runtime dynamic libraries"},
                ],
            },
            "tools": {
                "components": [
                    {"type": "application", "name": "blood", "version": "0.0.26"},
                    {"type": "application", "name": "rustc", "version": rustc_ver},
                    {"type": "application", "name": "cmake", "version": cmake_ver},
                ]
            }
        },
        "components": components,
        "dependencies": [
            {
                "ref": root_ref,
                "dependsOn": dep_refs,
            }
        ]
    });
    validate_cyclonedx(&sbom, &root_ref);
    let mut sbom_bytes = serde_json::to_vec_pretty(&sbom).unwrap();
    sbom_bytes.push(b'\n');
    fs::write(stage.join("sbom.cdx.json"), &sbom_bytes).unwrap();
    fs::write(dest.join(&sbom_name), &sbom_bytes).unwrap();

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
        Command::new(&cmake)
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

    let archive_hash = hash(&dest.join(&archive));
    let sbom_hash = hash(&dest.join(&sbom_name));
    let meta_doc = json!({
        "schema_version": "1.0",
        "kind": "comic-sol-native-release-metadata",
        "name": "comic-sol",
        "version": version,
        "platform": target,
        "os": os_label,
        "architecture": arch_label,
        "target_triple": env!("COMIC_SOL_TARGET"),
        "python_runtime_required": false,
        "archive": {
            "filename": archive,
            "sha256": archive_hash,
            "size_bytes": fs::metadata(dest.join(&archive)).unwrap().len(),
        },
        "binary": {
            "filename": exe,
            "sha256": binary_hash,
            "size_bytes": fs::metadata(stage.join(&exe)).unwrap().len(),
        },
        "sbom": {
            "filename": sbom_name,
            "format": "CycloneDX-1.6",
            "sha256": sbom_hash,
            "component_count": sbom["components"].as_array().unwrap().len(),
        },
    });
    let mut meta_bytes = serde_json::to_vec_pretty(&meta_doc).unwrap();
    meta_bytes.push(b'\n');
    fs::write(dest.join(&metadata_name), &meta_bytes).unwrap();

    // Keep archive ZIP on line 1 for installer_smoke compatibility, followed by SBOM, metadata, installers.
    let mut sums = String::new();
    for name in [
        archive.as_str(),
        sbom_name.as_str(),
        metadata_name.as_str(),
        "install.sh",
        "install.ps1",
    ] {
        sums.push_str(&format!("{}  {name}\n", hash(&dest.join(name))));
    }
    fs::write(dest.join("SHA256SUMS"), sums).unwrap();
    println!("Unsigned candidate {archive}");
}

// Collect notices from the same verified source trees used for this build.
fn notices(root: &Path, metadata: &Value) -> String {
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
    let mut crates = BTreeMap::new();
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
