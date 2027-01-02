// Isolated installer mechanics. Production signing is deliberately not simulated
// as release evidence. Only accept the local test's exact manifest and paths.
use std::{env, fs, path::Path, process::Command};

fn main() {
    let args: Vec<_> = env::args_os().collect();
    if args.get(1).is_some_and(|v| v == "verify-blob") {
        assert_eq!(args.len(), 9);
        assert_eq!(args[2], "--bundle");
        assert_eq!(args[4], "--certificate-identity");
        assert_eq!(
            args[5],
            "https://github.com/wenn-id/comicsol/.github/workflows/release-native.yml@refs/heads/main"
        );
        assert_eq!(args[6], "--certificate-oidc-issuer");
        assert_eq!(args[7], "https://token.actions.githubusercontent.com");
        assert_eq!(fs::read(&args[3]).unwrap(), b"unsigned test fixture");
        assert_eq!(
            fs::read(&args[8]).unwrap(),
            fs::read(env::var_os("FIXTURE_SUMS").unwrap()).unwrap()
        );
        return;
    }
    if cfg!(windows) {
        smoke(&args, "powershell.exe");
        if Command::new("pwsh")
            .arg("-Version")
            .output()
            .is_ok_and(|out| out.status.success())
        {
            smoke(&args, "pwsh");
        }
    } else {
        smoke(&args, "sh");
    }
}

fn smoke(args: &[std::ffi::OsString], shell: &str) {
    // PowerShell treats verbatim paths returned by canonicalize as remote paths.
    // Use ordinary absolute paths and keep the host execution policy intact.
    let local = |p: &Path| {
        if cfg!(windows) {
            std::path::absolute(p).unwrap()
        } else {
            p.canonicalize().unwrap()
        }
    };
    let dist = local(Path::new(&args[1]));
    let scratch = local(&env::temp_dir()).join(format!("installer-test-{}", std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let home = scratch.join("home");
    fs::create_dir(&home).unwrap();
    let root = home.join("parent with spaces").join("runtime");
    let data = home.join("projects");
    fs::create_dir(&data).unwrap();
    fs::write(data.join("existing.txt"), b"user data").unwrap();
    let sums = dist.join("SHA256SUMS");
    let manifest = fs::read_to_string(&sums).unwrap();
    let (digest, file) = manifest.lines().next().unwrap().split_once("  ").unwrap();
    assert!(file.ends_with(".zip") && Path::new(file).components().count() == 1);
    let bundle = home.join("signature-test");
    fs::write(&bundle, b"unsigned test fixture").unwrap();

    let fault_script = home.join(if cfg!(windows) {
        "fault.ps1"
    } else {
        "fault.sh"
    });
    let invoke =
        |target_root: &Path, uninstall: bool, valid: bool, archive_override: Option<&Path>| {
            let mut c = if cfg!(windows) {
                let mut cmd = Command::new(shell);
                cmd.env_remove("PSModulePath");
                cmd.args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(if fault_script.is_file() {
                    fault_script.clone()
                } else {
                    dist.join("install.ps1")
                })
                .arg("-InstallRoot");
                cmd
            } else {
                let mut cmd = Command::new("sh");
                cmd.arg(if fault_script.is_file() {
                    fault_script.clone()
                } else {
                    dist.join("install.sh")
                })
                .arg("--install-root");
                cmd
            };
            c.arg(target_root)
                .current_dir(&home)
                .env("HOME", &home)
                .env("USERPROFILE", &home)
                .env("COMIC_SOL_COSIGN", env::current_exe().unwrap())
                .env("FIXTURE_SUMS", &sums)
                .env("COMIC_SOL_OUTPUT_ROOT", &data);
            if uninstall {
                c.arg(if cfg!(windows) {
                    "-Uninstall"
                } else {
                    "--uninstall"
                });
            } else {
                let flags = if cfg!(windows) {
                    ["-Archive", "-SHA256", "-Checksums", "-Signature"]
                } else {
                    ["--archive", "--sha256", "--checksums", "--signature"]
                };
                c.arg(flags[0])
                    .arg(archive_override.unwrap_or(&dist.join(file)))
                    .arg(flags[1])
                    .arg(if valid || archive_override.is_some() {
                        digest
                    } else {
                        "0000000000000000000000000000000000000000000000000000000000000000"
                    })
                    .arg(flags[2])
                    .arg(&sums)
                    .arg(flags[3])
                    .arg(&bundle);
            }
            let out = c.output().unwrap();
            if fault_script.is_file() {
                assert!(
                    String::from_utf8_lossy(&out.stderr).contains("FAULT_AFTER_SWAP"),
                    "{out:?}"
                );
            }
            assert_eq!(out.status.success(), valid, "{out:?}");
            assert_eq!(fs::read(data.join("existing.txt")).unwrap(), b"user data");
        };

    // 1. Clean uninstall on a non-existent nested install root must succeed idempotently.
    let nested_missing = home.join("clean-missing/sub/runtime");
    invoke(&nested_missing, true, true, None);
    assert!(!home.join("clean-missing").exists());

    // 2. Sensitive root ($HOME) must be refused on uninstall.
    invoke(&home, true, false, None);

    // 3. Clean install + idempotent upgrade/reinstall.
    let app = root
        .join("bin")
        .join(format!("comic-sol{}", env::consts::EXE_SUFFIX));
    for _ in 0..2 {
        invoke(&root, false, true, None);
        assert_eq!(
            fs::read(&app).unwrap(),
            fs::read(
                dist.join("unpacked/comic-sol")
                    .join(app.file_name().unwrap())
            )
            .unwrap()
        );
    }

    // 4. Failed install with wrong digest must preserve existing healthy runtime and user data.
    invoke(&root, false, false, None);
    assert!(
        Command::new(&app)
            .arg("--json")
            .arg("doctor")
            .arg("--output-root")
            .arg(&data)
            .status()
            .unwrap()
            .success()
    );

    // Corruption with the correct expected digest and a rejected signature must
    // both leave the previous installation usable.
    let previous = fs::read(&app).unwrap();
    let corrupt = home.join(file);
    fs::write(&corrupt, b"truncated").unwrap();
    invoke(&root, false, false, Some(&corrupt));
    fs::write(&bundle, b"invalid").unwrap();
    invoke(&root, false, false, Some(&dist.join(file)));
    fs::write(&bundle, b"unsigned test fixture").unwrap();
    assert_eq!(fs::read(&app).unwrap(), previous);
    // Exercise the rollback trap after both trees have been replaced. Only a
    // disposable copy of the script receives a fault, never the shipped bytes.
    let (installer, publication, failure) = if cfg!(windows) {
        (
            "install.ps1",
            "$StablePublished = $true",
            "throw 'FAULT_AFTER_SWAP'",
        )
    } else {
        (
            "install.sh",
            "STABLE_PUBLISHED=1",
            "echo 'FAULT_AFTER_SWAP' >&2\nfalse",
        )
    };
    let script = fs::read_to_string(dist.join(installer)).unwrap();
    assert_eq!(script.matches(publication).count(), 1);
    fs::write(
        &fault_script,
        script.replace(publication, &format!("{publication}\n{failure}")),
    )
    .unwrap();
    let pointer = fs::read(root.join("active-version")).unwrap();
    let version = std::str::from_utf8(&pointer).unwrap().trim();
    let trees = [root.join("bin"), root.join("versions").join(version)];
    for tree in &trees {
        fs::write(tree.join("previous-install.txt"), b"previous").unwrap();
    }
    invoke(&root, false, false, Some(&dist.join(file)));
    fs::remove_file(&fault_script).unwrap();
    for tree in &trees {
        assert_eq!(
            fs::read(tree.join("previous-install.txt")).unwrap(),
            b"previous"
        );
    }
    assert_eq!(fs::read(root.join("active-version")).unwrap(), pointer);
    assert_eq!(fs::read(&app).unwrap(), previous);

    // 5. Verify UTF-8 without BOM on active-version marker file.
    let active_bytes = fs::read(root.join("active-version")).unwrap();
    assert!(
        !active_bytes.starts_with(&[0xEF, 0xBB, 0xBF]),
        "active-version must not contain a UTF-8 BOM"
    );

    fs::create_dir(root.join("bin.new")).unwrap();
    fs::write(root.join("active-version.new"), b"stale").unwrap();
    fs::write(root.join(".comic-sol-install.new"), b"stale").unwrap();
    let uninstall_root = if cfg!(windows) {
        root.with_file_name("RUNTIME")
    } else {
        root.clone()
    };
    // 6. Clean uninstall + idempotent repeated uninstall.
    invoke(&uninstall_root, true, true, None);
    for stale in ["bin.new", "active-version.new", ".comic-sol-install.new"] {
        assert!(!root.join(stale).exists());
    }
    assert!(!app.exists());
    invoke(&root, true, true, None);

    fs::remove_dir_all(scratch).unwrap();
}
