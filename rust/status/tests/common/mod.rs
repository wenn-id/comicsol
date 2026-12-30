use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
pub struct Sandbox(pub PathBuf);
impl Sandbox {
    pub fn new(label: &str) -> Self {
        let p = std::env::temp_dir().join(format!("comic-sol-{label}-{}", std::process::id()));
        fs::create_dir(&p).unwrap();
        let s = Self(p.canonicalize().unwrap());
        fs::create_dir(s.0.join("home")).unwrap();
        s
    }
    pub fn command(&self) -> Command {
        let home = self.0.join("home");
        let mut c = Command::new(
            std::env::var_os("COMIC_SOL_NATIVE_TEST_EXE")
                .unwrap_or_else(|| env!("CARGO_BIN_EXE_comic-sol").into()),
        );
        c.current_dir(&self.0)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("APPDATA", home.join("AppData/Roaming"))
            .env("CODEX_HOME", home.join(".codex"))
            .env("PATH", self.0.join("empty"))
            .env_remove("PYTHONPATH")
            .env_remove("PYTHONHOME");
        c
    }
    pub fn invoke(&self, args: &[&str], input: Option<Value>, success: bool) -> Value {
        let mut proc = self
            .command()
            .arg("--json")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(input) = input {
            proc.stdin
                .take()
                .unwrap()
                .write_all(&serde_json::to_vec(&input).unwrap())
                .unwrap();
        }
        let out = proc.wait_with_output().unwrap();
        let result: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{args:?}: {out:?}"));
        assert_eq!(
            out.status.success(),
            success,
            "{args:?}: {result} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(result["ok"], success);
        assert!(
            result["command"].is_string()
                && result.get("data").is_some()
                && result.get("error").is_some()
        );
        result
    }
    pub fn ok(&self, args: &[&str]) -> Value {
        self.invoke(args, None, true)["data"].take()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
pub fn read(path: impl AsRef<Path>) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
