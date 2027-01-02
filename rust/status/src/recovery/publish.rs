use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use base64::{Engine, engine::general_purpose::STANDARD};
use cap_fs_ext::OpenOptionsFollowExt;
use cap_primitives::fs::{self as cap, FollowSymlinks, OpenOptions};
use serde_json::{Value, json};

use super::{check_existing_regular, recover_one};
use crate::error::{Error, Result, contract};
use crate::manifest;
use crate::project_fs::{self, LockedProject};
use crate::validation::bytes_hash;

const TX_BASE: &str = "logs/transactions";
const JOURNAL: &str = "journal.json";
const JOURNAL_TEMP: &str = ".journal.json.00000000.tmp";
const MAX_BACKUP: u64 = 128 * 1024 * 1024;

#[derive(Clone)]
pub enum Change {
    Replace(String, Vec<u8>),
    Append(&'static str, Vec<u8>),
}

pub fn publish(project: &LockedProject, operation: &str, changes: Vec<Change>) -> Result<()> {
    let mut seen = std::collections::HashSet::new();
    for change in &changes {
        let raw = match change {
            Change::Replace(path, _) => path.as_str(),
            Change::Append(path, _) => *path,
        };
        let path = project_fs::relative_path(raw)?
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        let normalized = Path::new(&path)
            .components()
            .collect::<std::path::PathBuf>();
        if super::protected(&normalized) || !seen.insert(normalized) {
            return Err(Error::invalid("duplicate or protected transaction target"));
        }
    }
    let root = project.root();
    let path = Path::new(TX_BASE);
    let (logs, name) = project_fs::target(root, path, true)?.expect("parents created");
    let name = Path::new(name);
    if project_fs::metadata(&logs, name)?.is_none() {
        cap::create_dir(&logs, name, &cap::DirOptions::new())?;
        project_fs::sync_directory(root)?;
        project_fs::sync_directory(&logs)?;
    }
    let base = project_fs::open_dir(&logs, name)?;
    mark_quarantined_writes_resumed(&base, project_fs::sync_directory)?;
    let id = project_fs::names(&base)?
        .iter()
        .filter_map(|name| name.to_str()?.trim().parse::<u64>().ok())
        .max()
        .unwrap_or_default()
        .checked_add(1)
        .ok_or_else(|| Error::invalid("transaction ID exceeds supported range"))?;
    let id = id.to_string();
    let name = Path::new(&id);
    cap::create_dir(&base, name, &cap::DirOptions::new())?;
    let tx = project_fs::open_dir(&base, name)?;

    let outcome = (|| {
        project_fs::sync_directory(&base)?;
        write_journal(&tx, operation, "staging", &[])?;
        let mut targets = Vec::new();
        for (index, change) in changes.iter().enumerate() {
            targets.push(stage(root, &tx, &id, index + 1, change)?);
        }
        write_journal(&tx, operation, "publishing", &targets)?;
        for target in &targets {
            apply(root, &tx, target)?;
        }
        write_journal(&tx, operation, "committed", &targets)
    })();
    // Use the same guarded rollback path as the next invocation after a process crash.
    let cleanup = (|| -> Result<()> {
        if recover_one(root, &tx, &id)? {
            drop(tx);
            cap::remove_dir(&base, name)?;
            project_fs::sync_directory(&base)?;
        }
        Ok(())
    })();
    // A committed journal is authoritative. Recovery can retry its cleanup.
    if outcome.is_err() {
        cleanup?;
    }
    outcome
}

/// Record that native writes are resuming beside quarantined journals,
/// matching Python transaction entry: re-arming such a journal later may
/// only complete no-op undo, never undo work published here.
fn mark_quarantined_writes_resumed(
    base: &File,
    mut sync: impl FnMut(&File) -> io::Result<()>,
) -> Result<()> {
    for name in project_fs::names(base)? {
        let Ok(tx) = project_fs::open_dir(base, Path::new(&name)) else {
            continue;
        };
        let children = project_fs::names(&tx)?;
        let quarantined = children.iter().any(|child| {
            child.to_str().is_some_and(|child| {
                child.starts_with("journal.quarantined") && child.ends_with(".json")
            })
        });
        if !quarantined {
            continue;
        }
        if project_fs::metadata(&tx, Path::new("writes-resumed"))?.is_none() {
            let mut marker = write_new(&tx, "writes-resumed")?;
            marker.write_all(b"writes resumed after quarantine\n")?;
            marker.sync_all()?;
        }
        // A previous attempt may have created the marker but failed this sync.
        sync(&tx)?;
    }
    Ok(())
}

fn write_journal(tx: &File, operation: &str, phase: &str, targets: &[Value]) -> Result<()> {
    let bytes = manifest::compact(&json!({
        "operation":operation,"phase":phase,"schema_version":contract::JOURNAL_SCHEMA_VERSION,
        "targets":targets,
    }));
    if bytes.len() > contract::MAX_JOURNAL_BYTES {
        return Err(Error::limit(format!(
            "the file size limit of {} bytes",
            contract::MAX_JOURNAL_BYTES
        )));
    }
    // Recovery must be able to read every journal the writer publishes.
    let document = std::str::from_utf8(&bytes).expect("canonical JSON is UTF-8");
    manifest::parse_journal_document(document)?;
    let mut temp = write_new(tx, JOURNAL_TEMP)?;
    temp.write_all(&bytes)?;
    temp.sync_all()?;
    drop(temp);
    cap::rename(tx, Path::new(JOURNAL_TEMP), tx, Path::new(JOURNAL))?;
    project_fs::sync_directory(tx)?;
    Ok(())
}

fn write_new(dir: &File, name: &str) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    options.follow(FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_primitives::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(cap::open(dir, Path::new(name), &options)?)
}

fn stage(root: &File, tx: &File, id: &str, index: usize, change: &Change) -> Result<Value> {
    let (path, payload) = match change {
        Change::Replace(path, data) => (path.as_str(), data),
        Change::Append(path, data) => (*path, data),
    };
    let relative = project_fs::relative_path(path)?;
    let mut existing = None;
    if let Some((parent, name)) = project_fs::target(root, &relative, false)? {
        let name = Path::new(name);
        if let Some(meta) = project_fs::metadata(&parent, name)? {
            if !meta.is_file() {
                return Err(io::Error::from(io::ErrorKind::IsADirectory).into());
            }
            existing = Some(project_fs::open_file(&parent, name, false, false)?);
        }
    }
    if matches!(change, Change::Append(_, _)) {
        let exists = existing.is_some();
        let (size, offset, torn, separator) = existing
            .as_mut()
            .map(append_position)
            .transpose()?
            .unwrap_or_default();
        let mut append = Vec::with_capacity(payload.len() + usize::from(separator));
        if separator {
            append.push(b'\n');
        }
        append.extend(payload);
        return Ok(json!({
            "operation":"append", "path":path, "original_exists":exists,
            "original_size":size, "repair_size":offset, "original_tail":STANDARD.encode(torn),
            "payload":STANDARD.encode(append),
        }));
    }
    let basename = relative
        .file_name()
        .and_then(|name| name.to_str())
        .expect("transaction basename");
    let backup_name = format!("backup-{index:03}-{basename}");
    let (backup, backup_sha256) = if let Some(input) = existing {
        let mut destination = write_new(tx, &backup_name)?;
        let mut hasher = sha2::Sha256::new();
        let mut total = 0u64;
        let mut buf = [0u8; 64 * 1024];
        let mut reader = input.take(MAX_BACKUP + 1);
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_BACKUP {
                return Err(Error::limit(format!(
                    "the file size limit of {MAX_BACKUP} bytes"
                )));
            }
            use sha2::Digest;
            hasher.update(&buf[..n]);
            destination.write_all(&buf[..n])?;
        }
        destination.sync_all()?;
        use sha2::Digest;
        (
            Some(format!("{TX_BASE}/{id}/{backup_name}")),
            Some(format!("{:x}", hasher.finalize())),
        )
    } else {
        (None, None)
    };
    let staged = format!("staged-{index:03}-{basename}");
    let staged_sha256 = bytes_hash(payload);
    let mut destination = write_new(tx, &staged)?;
    destination.write_all(payload)?;
    destination.sync_all()?;
    drop(destination);
    // A create has no backup, and publication moves the staged file into
    // place, so keep an independent evidence copy recovery can use to
    // corroborate undoing the creation after a crash (matching Python).
    let evidence = if backup.is_none() {
        let name = format!("evidence-{index:03}-{basename}");
        let mut destination = write_new(tx, &name)?;
        destination.write_all(payload)?;
        destination.sync_all()?;
        Some(format!("{TX_BASE}/{id}/{name}"))
    } else {
        None
    };
    Ok(json!({
        "path": path,
        "backup": backup,
        "backup_sha256": backup_sha256,
        "staged": format!("{TX_BASE}/{id}/{staged}"),
        "staged_sha256": staged_sha256,
        "evidence": evidence,
    }))
}

fn append_position(file: &mut File) -> Result<(u64, u64, Vec<u8>, bool)> {
    let size = file.seek(SeekFrom::End(0))?;
    if size == 0 {
        return Ok((0, 0, Vec::new(), false));
    }
    let mut cursor = size;
    let mut chunks = Vec::new();
    let mut scanned = 0;
    let offset = loop {
        let count = cursor.min(64 * 1024) as usize;
        cursor -= count as u64;
        file.seek(SeekFrom::Start(cursor))?;
        let mut chunk = vec![0; count];
        file.read_exact(&mut chunk)?;
        if let Some(newline) = chunk.iter().rposition(|&byte| byte == b'\n') {
            chunks.push(chunk.split_off(newline + 1));
            break cursor + newline as u64 + 1;
        }
        scanned += count;
        if scanned > contract::MAX_JSON_BYTES {
            return Err(Error::limit(
                "the transaction journal size limit for a torn event log",
            ));
        }
        chunks.push(chunk);
        if cursor == 0 {
            break 0;
        }
    };
    let tail: Vec<_> = chunks.into_iter().rev().flatten().collect();
    if tail.is_empty() {
        Ok((size, size, tail, false))
    } else if serde_json::from_slice::<Value>(&tail).is_ok() {
        Ok((size, size, Vec::new(), true))
    } else {
        Ok((size, offset, tail, false))
    }
}

fn apply(root: &File, tx: &File, target: &Value) -> Result<()> {
    let path = project_fs::relative_path(target["path"].as_str().expect("staged target path"))?;
    let (parent, name) = project_fs::target(root, &path, true)?.expect("parents created");
    check_existing_regular(&parent, name)?;
    let name = Path::new(name);
    if target["operation"] == "append" {
        let offset = target["repair_size"]
            .as_u64()
            .expect("staged append offset");
        let bytes = STANDARD
            .decode(target["payload"].as_str().expect("staged append payload"))
            .expect("internally encoded append payload");
        let mut file = project_fs::open_file(&parent, name, true, true)?;
        if file.metadata()?.len() < offset {
            return Err(Error::invalid(
                "append journal refers to a missing log prefix",
            ));
        }
        file.set_len(offset)?;
        file.seek(SeekFrom::Start(offset))?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    } else {
        let staged = Path::new(target["staged"].as_str().expect("staged filename"));
        let basename = Path::new(staged.file_name().expect("staged basename"));
        cap::rename(tx, basename, &parent, name)?;
        project_fs::sync_directory(tx)?;
    }
    project_fs::sync_directory(&parent)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let index = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("comic-sol-resume-{}-{index}", std::process::id()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn second_writer_times_out_until_lock_is_released() {
        let fixture = Fixture::new();
        let locked = LockedProject::open(&fixture.0, false).unwrap();
        let contender =
            || LockedProject::open_with_timeout(&fixture.0, false, std::time::Duration::ZERO);
        assert_eq!(contender().err().unwrap().code(), "CS-PROJ-004");
        drop(locked);
        assert!(contender().is_ok());
    }

    #[test]
    fn reject_protected_or_repeated_targets_before_staging() {
        let fixture = Fixture::new();
        let locked = LockedProject::open(&fixture.0, false).unwrap();
        for target in [
            "Logs/Transactions/1/journal.json",
            ".comic-sol.lock",
            "PLAN/./story.json",
        ] {
            assert!(
                publish(
                    &locked,
                    "invalid",
                    vec![
                        Change::Replace("plan/story.json".into(), vec![]),
                        Change::Replace(target.into(), vec![])
                    ]
                )
                .is_err()
            );
        }
        assert!(!fixture.0.join("logs/transactions").exists());
        assert!(!fixture.0.join("plan").exists());
    }

    #[test]
    fn recovers_at_each_publication_boundary() {
        for committed in [false, true] {
            for published in 0..=3 {
                if committed && published != 3 {
                    continue;
                }
                let fixture = Fixture::new();
                let path = &fixture.0;
                fs::create_dir_all(path.join("logs/transactions")).unwrap();
                fs::write(path.join("project.json"), b"old").unwrap();
                fs::write(path.join("logs/stage-cache.json"), b"old cache").unwrap();
                fs::write(path.join("logs/events.jsonl"), b"{}\n{torn").unwrap();
                {
                    // Make the durable state a process would leave at this boundary.
                    let project = LockedProject::open(path, true)
                        .unwrap_or_else(|_| panic!("open {}", path.display()));
                    let base = project_fs::open_dir(project.root(), Path::new("logs")).unwrap();
                    let base = project_fs::open_dir(&base, Path::new("transactions")).unwrap();
                    cap::create_dir(&base, Path::new("1"), &cap::DirOptions::new()).unwrap();
                    let tx = project_fs::open_dir(&base, Path::new("1")).unwrap();
                    let changes = [
                        Change::Replace("logs/stage-cache.json".into(), b"new cache".to_vec()),
                        Change::Append("logs/events.jsonl", b"{\"done\":true}\n".to_vec()),
                        Change::Replace("project.json".into(), b"new".to_vec()),
                    ];
                    let targets: Vec<_> = changes
                        .iter()
                        .enumerate()
                        .map(|(index, change)| {
                            stage(project.root(), &tx, "1", index + 1, change).unwrap()
                        })
                        .collect();
                    write_journal(&tx, "resume-recovery", "publishing", &targets).unwrap();
                    for target in &targets[..published] {
                        apply(project.root(), &tx, target).unwrap();
                    }
                    if committed {
                        write_journal(&tx, "resume-recovery", "committed", &targets).unwrap();
                    }
                }
                let _project = LockedProject::open(path, true).unwrap();
                let expected: [(&str, &[u8], &[u8]); 3] = [
                    ("project.json", b"old", b"new"),
                    ("logs/stage-cache.json", b"old cache", b"new cache"),
                    ("logs/events.jsonl", b"{}\n{torn", b"{}\n{\"done\":true}\n"),
                ];
                for (relative, old, new) in expected {
                    assert_eq!(
                        fs::read(path.join(relative)).unwrap(),
                        if committed { new } else { old }
                    );
                }
                assert_eq!(
                    0,
                    fs::read_dir(path.join("logs/transactions"))
                        .unwrap()
                        .count()
                );
            }
        }
    }

    #[test]
    fn failed_staging_leaves_existing_file_bytes() {
        let fixture = Fixture::new();
        let path = &fixture.0;
        fs::create_dir_all(path.join("logs/events.jsonl")).unwrap();
        fs::write(path.join("project.json"), b"old").unwrap();
        fs::write(path.join("logs/stage-cache.json"), b"old cache").unwrap();
        let project = LockedProject::open(path, true).unwrap();
        assert!(
            publish(
                &project,
                "resume-recovery",
                vec![
                    Change::Replace("logs/stage-cache.json".into(), b"new".to_vec()),
                    Change::Append("logs/events.jsonl", b"invalid".to_vec()),
                    Change::Replace("project.json".into(), b"new".to_vec()),
                ]
            )
            .is_err()
        );
        assert_eq!(
            b"old",
            fs::read(path.join("project.json")).unwrap().as_slice()
        );
        assert_eq!(
            b"old cache",
            fs::read(path.join("logs/stage-cache.json"))
                .unwrap()
                .as_slice()
        );
        assert!(path.join("logs/events.jsonl").is_dir());
        assert_eq!(
            0,
            fs::read_dir(path.join("logs/transactions"))
                .unwrap()
                .count()
        );
    }

    fn plant_journal(path: &Path, phase: &str, targets: Vec<Value>, marker: bool) {
        let tx = path.join("logs/transactions/1");
        fs::create_dir_all(&tx).unwrap();
        let journal = json!({
            "operation": "test",
            "phase": phase,
            "schema_version": contract::JOURNAL_SCHEMA_VERSION,
            "targets": targets,
        });
        fs::write(tx.join("journal.json"), manifest::compact(&journal)).unwrap();
        if marker {
            fs::write(tx.join("writes-resumed"), b"writes resumed\n").unwrap();
        }
    }

    #[test]
    fn terminal_and_staging_journals_are_cleaned_up_without_undo() {
        // A rolled_back/staging journal above the generic JSON string
        // limit must not replay its append undo over a later commit;
        // only `publishing` journals undo, as in Python recovery.
        for phase in ["staging", "rolled_back", "committed"] {
            let fixture = Fixture::new();
            let path = &fixture.0;
            fs::create_dir_all(path.join("logs")).unwrap();
            fs::write(path.join("project.json"), b"old").unwrap();
            let before = b"{\"event\":\"before\"}\n";
            let inner = b"{\"event\":\"inner\"}\n";
            let mut log = before.to_vec();
            log.extend(inner);
            fs::write(path.join("logs/events.jsonl"), &log).unwrap();
            plant_journal(
                path,
                phase,
                vec![json!({
                    "operation": "append",
                    "path": "logs/events.jsonl",
                    "original_exists": true,
                    "original_size": before.len(),
                    "repair_size": before.len(),
                    "original_tail": "",
                    "payload": STANDARD.encode(vec![b'y'; 49_153]),
                })],
                false,
            );
            let _project = LockedProject::open(path, true).unwrap();
            assert_eq!(log, fs::read(path.join("logs/events.jsonl")).unwrap());
            assert_eq!(
                0,
                fs::read_dir(path.join("logs/transactions"))
                    .unwrap()
                    .count()
            );
        }
    }

    #[test]
    fn large_torn_tail_publishes_and_recovers_under_journal_limits() {
        // The 65,553-byte torn tail base64-encodes past the generic
        // 65,536-char JSON string cap; the journal-specific limits must
        // let the native writer publish it and native recovery read it.
        let torn = vec![b'x'; 65_553];
        let before = b"{\"event\":\"before\"}\n";

        // Publish: repairing the torn tail succeeds and cleans up.
        let fixture = Fixture::new();
        let path = &fixture.0;
        fs::create_dir_all(path.join("logs")).unwrap();
        fs::write(path.join("project.json"), b"old").unwrap();
        let mut log = before.to_vec();
        log.extend(&torn);
        fs::write(path.join("logs/events.jsonl"), &log).unwrap();
        {
            let project = LockedProject::open(path, true).unwrap();
            publish(
                &project,
                "resume-recovery",
                vec![Change::Append(
                    "logs/events.jsonl",
                    b"{\"event\":\"after\"}\n".to_vec(),
                )],
            )
            .unwrap();
        }
        let mut expected = before.to_vec();
        expected.extend(b"{\"event\":\"after\"}\n");
        assert_eq!(expected, fs::read(path.join("logs/events.jsonl")).unwrap());

        // Recover: a publishing journal carrying the large tail restores
        // the exact pre-transaction log after the append was applied.
        let fixture = Fixture::new();
        let path = &fixture.0;
        fs::create_dir_all(path.join("logs")).unwrap();
        fs::write(path.join("project.json"), b"old").unwrap();
        fs::write(path.join("logs/events.jsonl"), &expected).unwrap();
        plant_journal(
            path,
            "publishing",
            vec![json!({
                "operation": "append",
                "path": "logs/events.jsonl",
                "original_exists": true,
                "original_size": before.len() + torn.len(),
                "repair_size": before.len(),
                "original_tail": STANDARD.encode(&torn),
                "payload": STANDARD.encode(b"{\"event\":\"after\"}\n"),
            })],
            false,
        );
        let _project = LockedProject::open(path, true).unwrap();
        assert_eq!(log, fs::read(path.join("logs/events.jsonl")).unwrap());

        // Control: an append whose base64 payload exceeds the
        // journal-specific string limit is refused before publishing.
        let fixture = Fixture::new();
        let path = &fixture.0;
        fs::create_dir_all(path.join("logs")).unwrap();
        fs::write(path.join("project.json"), b"old").unwrap();
        fs::write(path.join("logs/events.jsonl"), before).unwrap();
        let project = LockedProject::open(path, true).unwrap();
        let oversized = vec![b'z'; contract::MAX_JOURNAL_STRING_CHARS / 4 * 3 + 3];
        assert!(
            publish(
                &project,
                "resume-recovery",
                vec![Change::Append("logs/events.jsonl", oversized)],
            )
            .is_err()
        );
        assert_eq!(
            before.as_slice(),
            fs::read(path.join("logs/events.jsonl")).unwrap()
        );
    }

    #[test]
    fn retry_syncs_existing_marker_after_directory_sync_failure() {
        let fixture = Fixture::new();
        let path = &fixture.0;
        let tx = path.join("logs/transactions/1");
        fs::create_dir_all(&tx).unwrap();
        fs::write(tx.join("journal.quarantined.json"), b"{}").unwrap();
        fs::write(path.join("project.json"), b"old").unwrap();
        let project = LockedProject::open(path, true).unwrap();
        let logs = project_fs::open_dir(project.root(), Path::new("logs")).unwrap();
        let base = project_fs::open_dir(&logs, Path::new("transactions")).unwrap();
        let mut attempts = 0;
        let mut sync = |dir: &File| {
            assert!(tx.join("writes-resumed").is_file());
            attempts += 1;
            if attempts == 1 {
                return Err(io::Error::other("marker sync failed"));
            }
            project_fs::sync_directory(dir)
        };
        assert!(mark_quarantined_writes_resumed(&base, &mut sync).is_err());
        mark_quarantined_writes_resumed(&base, &mut sync).unwrap();
        assert_eq!(attempts, 2);
    }

    #[test]
    fn absent_create_target_needs_no_evidence_on_retry() {
        for parent_exists in [true, false] {
            let fixture = Fixture::new();
            let path = &fixture.0;
            fs::write(path.join("project.json"), b"old").unwrap();
            if parent_exists {
                fs::create_dir_all(path.join("pages")).unwrap();
            }
            plant_journal(
                path,
                "publishing",
                vec![json!({
                    "path": "pages/page-001.png",
                    "backup": null,
                    "staged": "logs/transactions/1/staged-001",
                })],
                false,
            );
            let _project = LockedProject::open(path, true).unwrap();
            assert!(!path.join("logs/transactions/1").exists());
            assert!(!path.join("pages/page-001.png").exists());
        }
    }

    #[test]
    fn writes_resumed_marker_and_missing_evidence_block_create_undo() {
        // A re-armed journal beside the writes-resumed marker is refused
        // and quarantined without deleting newer work, and a create-undo
        // without staged/evidence corroboration never deletes on the
        // journal's claim alone.
        for marker in [true, false] {
            let fixture = Fixture::new();
            let path = &fixture.0;
            fs::create_dir_all(path.join("pages")).unwrap();
            fs::write(path.join("project.json"), b"old").unwrap();
            fs::write(path.join("pages/page-001.png"), b"created").unwrap();
            plant_journal(
                path,
                "publishing",
                vec![json!({
                    "path": "pages/page-001.png",
                    "backup": null,
                    "staged": "logs/transactions/1/staged-001-page-001.png",
                })],
                marker,
            );
            let opened = LockedProject::open(path, true);
            assert!(opened.is_err());
            assert!(
                path.join("logs/transactions/1/journal.quarantined.json")
                    .is_file()
            );
            assert!(!path.join("logs/transactions/1/journal.json").exists());
            assert_eq!(
                b"created",
                fs::read(path.join("pages/page-001.png"))
                    .unwrap()
                    .as_slice()
            );
            // Quarantine prevents the failed journal from wedging subsequent opens.
            assert!(LockedProject::open(path, true).is_ok());
        }

        // With the evidence copy present, interrupted-create recovery
        // still deletes the created file.
        let fixture = Fixture::new();
        let path = &fixture.0;
        fs::create_dir_all(path.join("pages")).unwrap();
        fs::write(path.join("project.json"), b"old").unwrap();
        fs::write(path.join("pages/page-001.png"), b"created").unwrap();
        plant_journal(
            path,
            "publishing",
            vec![json!({
                "path": "pages/page-001.png",
                "backup": null,
                "staged": "logs/transactions/1/staged-001-page-001.png",
                "evidence": "logs/transactions/1/evidence-001-page-001.png",
            })],
            false,
        );
        fs::write(
            path.join("logs/transactions/1/evidence-001-page-001.png"),
            b"created",
        )
        .unwrap();
        let _project = LockedProject::open(path, true).unwrap();
        assert!(!path.join("pages/page-001.png").exists());

        // Native publication itself resumes writes beside a quarantined
        // journal and must drop the marker, like Python transaction entry.
        let fixture = Fixture::new();
        let path = &fixture.0;
        fs::create_dir_all(path.join("logs/transactions/1")).unwrap();
        fs::write(path.join("project.json"), b"old").unwrap();
        fs::write(path.join("logs/events.jsonl"), b"{}\n").unwrap();
        fs::write(
            path.join("logs/transactions/1/journal.quarantined.json"),
            b"{}",
        )
        .unwrap();
        let project = LockedProject::open(path, true).unwrap();
        publish(
            &project,
            "resume-recovery",
            vec![Change::Append("logs/events.jsonl", b"{}\n".to_vec())],
        )
        .unwrap();
        assert!(path.join("logs/transactions/1/writes-resumed").is_file());
    }
}
