mod publish;
pub use publish::{Change, publish};

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use cap_primitives::fs as cap;
use serde_json::Value;

use crate::error::{Error, Result, contract};
use crate::validation::is_sha256;
use crate::{manifest, project_fs};

enum Undo {
    Replace {
        path: PathBuf,
        raw_path: String,
        backup: Option<OsString>,
        backup_sha256: Option<String>,
        staged_sha256: Option<String>,
        corroboration: Vec<OsString>,
    },
    Append {
        path: PathBuf,
        raw_path: String,
        payload: Vec<u8>,
        original: Option<AppendState>,
    },
}

struct AppendState {
    size: u64,
    repair_size: u64,
    tail: Vec<u8>,
}

struct RecoveryErrors {
    messages: Vec<String>,
    has_limit: bool,
    has_boundary: bool,
}

impl RecoveryErrors {
    fn new() -> Self {
        Self {
            messages: Vec::new(),
            has_limit: false,
            has_boundary: false,
        }
    }

    fn push(&mut self, error: Error, context: &str) {
        if error.code() == "CS-SEC-002" {
            self.has_limit = true;
        } else if error.code() == "CS-SEC-001" {
            self.has_boundary = true;
        }
        let detail = error.detail().unwrap_or(error.exception());
        self.messages.push(format!("{context}: {detail}"));
    }

    fn push_msg(&mut self, message: String) {
        self.messages.push(message);
    }

    fn finish(self) -> Result<()> {
        if self.messages.is_empty() {
            return Ok(());
        }
        let summary = self.messages.join("; ");
        if self.has_limit {
            Err(Error::limit(summary))
        } else if self.has_boundary {
            Err(Error::boundary(&format!("security-error: {summary}")))
        } else {
            Err(Error::invalid(summary))
        }
    }
}

pub fn recover(root: &File, lock: &project_fs::ProjectLock) -> Result<()> {
    recover_strict(root, lock, false)
}

pub fn recover_strict(
    root: &File,
    _lock: &project_fs::ProjectLock,
    reject_quarantine: bool,
) -> Result<()> {
    let path = Path::new("logs/transactions");
    let Some((logs, name)) = project_fs::target(root, path, false)? else {
        return Ok(());
    };
    let name = Path::new(name);
    if !project_fs::metadata(&logs, name)?.is_some_and(|metadata| metadata.is_dir()) {
        return Ok(());
    }
    let transactions = project_fs::open_dir(&logs, name)?;
    let mut ids: Vec<u64> = project_fs::names(&transactions)?
        .iter()
        .filter_map(|name| {
            let name = name.to_str()?;
            let id: u64 = name.parse().ok()?;
            (id.to_string() == name).then_some(id)
        })
        .collect();
    // Roll back newest-first so each journal restores the state captured by the previous one.
    ids.sort_unstable_by(|a, b| b.cmp(a));
    let mut aggregate = RecoveryErrors::new();
    for id in ids {
        let name = id.to_string();
        let path = Path::new(&name);
        let dir = match project_fs::metadata(&transactions, path) {
            Ok(Some(meta)) if meta.is_dir() => match project_fs::open_dir(&transactions, path) {
                Ok(dir) => dir,
                Err(error) => {
                    aggregate.push(error, &format!("transaction {name}"));
                    continue;
                }
            },
            Ok(None) => continue,
            Ok(Some(_)) => {
                if reject_quarantine {
                    aggregate.push_msg(format!(
                        "transaction {name}: journal directory is not a regular directory"
                    ));
                }
                continue;
            }
            Err(error) => {
                aggregate.push(error, &format!("transaction {name}"));
                continue;
            }
        };
        if reject_quarantine && has_quarantined(&dir)? {
            aggregate.push_msg(format!(
                "transaction {name}: resolve quarantined journal before export"
            ));
            continue;
        }
        match recover_one(root, &dir, &name) {
            Ok(true) => {
                drop(dir);
                let _ = cap::remove_dir(&transactions, path);
                if let Err(error) = project_fs::sync_directory(&transactions) {
                    aggregate.push(error.into(), &format!("transaction {name} cleanup sync"));
                }
            }
            Ok(false) => {}
            Err(error) => {
                aggregate.push(error, &format!("transaction {name}"));
            }
        }
    }
    aggregate.finish()
}

fn has_quarantined(dir: &File) -> Result<bool> {
    Ok(project_fs::names(dir)?.iter().any(|child| {
        child
            .to_str()
            .is_some_and(|name| name.starts_with("journal.quarantined") && name.ends_with(".json"))
    }))
}

fn quarantine_journal(dir: &File) -> Result<()> {
    let mut candidate = String::from("journal.quarantined.json");
    let mut suffix = 2u64;
    while project_fs::entry_exists(dir, Path::new(&candidate))? {
        candidate = format!("journal.quarantined-{suffix}.json");
        suffix += 1;
    }
    cap::rename(dir, Path::new("journal.json"), dir, Path::new(&candidate))?;
    project_fs::sync_directory(dir)?;
    Ok(())
}

fn recover_one(root: &File, dir: &File, id: &str) -> Result<bool> {
    let filename = Path::new("journal.json");
    match cap::stat(dir, filename, cap::FollowSymlinks::No) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return discard_unpublished(dir),
        Err(error) => return Err(error.into()),
        Ok(meta) => {
            #[cfg(windows)]
            let reparse = {
                use cap_primitives::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            };
            #[cfg(not(windows))]
            let reparse = false;
            if reparse || meta.is_symlink() || !meta.is_file() {
                let _ = quarantine_journal(dir);
                return Err(Error::boundary(
                    "journal.json is not a regular file; refusing to act on it",
                ));
            }
        }
    }
    let journal = match manifest::read_journal(dir) {
        Ok(value) => value,
        Err(error) => {
            let _ = quarantine_journal(dir);
            return Err(error);
        }
    };
    if !journal.is_object() {
        let _ = quarantine_journal(dir);
        return Err(Error::invalid("journal is not an object"));
    }
    if let Some(version) = journal.get("schema_version")
        && version.as_str() != Some(contract::JOURNAL_SCHEMA_VERSION)
    {
        let _ = quarantine_journal(dir);
        return Err(Error::invalid("unsupported journal schema_version"));
    }
    let Some(entries) = journal.get("targets").and_then(Value::as_array) else {
        let _ = quarantine_journal(dir);
        return Err(Error::invalid("journal targets is not a list"));
    };
    let writes_resumed = project_fs::metadata(dir, Path::new("writes-resumed"))?.is_some();
    match journal.get("phase").and_then(Value::as_str) {
        Some("publishing") => {
            let plan = match entries
                .iter()
                .map(|entry| undo_for(entry, id))
                .collect::<Result<Vec<_>>>()
            {
                Ok(plan) => plan,
                Err(error) => {
                    let _ = quarantine_journal(dir);
                    return Err(error);
                }
            };
            for undo in &plan {
                if let Err(error) = undo.check(root, dir) {
                    let _ = quarantine_journal(dir);
                    return Err(error);
                }
            }
            let mut rollback_errors = RecoveryErrors::new();
            for undo in plan.iter().rev() {
                if let Err(error) = undo.run(root, dir, writes_resumed) {
                    rollback_errors.push(error, &format!("target {}", undo.raw_path()));
                }
            }
            if let Err(error) = rollback_errors.finish() {
                let _ = quarantine_journal(dir);
                return Err(error);
            }
        }
        Some("staging" | "rolled_back" | "committed") => {}
        _ => {
            let _ = quarantine_journal(dir);
            return Err(Error::invalid("journal has unknown phase"));
        }
    }
    for child in project_fs::names(dir)? {
        if child != filename.as_os_str() {
            let _ = cap::remove_file(dir, Path::new(&child));
        }
    }
    remove(dir, filename)?;
    project_fs::sync_directory(dir)?;
    Ok(true)
}

fn discard_unpublished(dir: &File) -> Result<bool> {
    let children = project_fs::names(dir)?;
    let only_temps = children.iter().all(|name| {
        name.to_str()
            .and_then(|name| name.strip_prefix(".journal.json.")?.strip_suffix(".tmp"))
            .is_some_and(|token| {
                token.len() == 8 && token.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                })
            })
            && matches!(project_fs::metadata(dir, Path::new(name)), Ok(Some(meta)) if meta.is_file())
    });
    if only_temps {
        for name in &children {
            remove(dir, Path::new(name))?;
        }
        project_fs::sync_directory(dir)?;
    }
    Ok(only_temps)
}

fn undo_for(entry: &Value, id: &str) -> Result<Undo> {
    let malformed = || Error::invalid("transaction journal entry is invalid");
    if !entry.is_object() {
        return Err(malformed());
    }
    let operation = entry.get("operation");
    if !matches!(operation, None | Some(Value::Null))
        && operation.and_then(Value::as_str) != Some("append")
    {
        return Err(malformed());
    }
    let raw_path = entry["path"].as_str().ok_or_else(malformed)?.to_owned();
    let path = project_fs::relative_path(&raw_path)?;
    let parts: Vec<_> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    if parts[0].eq_ignore_ascii_case(project_fs::LOCK_NAME)
        || (parts.len() >= 2
            && parts[0].eq_ignore_ascii_case("logs")
            && parts[1].eq_ignore_ascii_case("transactions"))
    {
        return Err(Error::boundary(
            "security-error: recovery target is protected",
        ));
    }
    if operation.and_then(Value::as_str) == Some("append") {
        let original_exists = entry["original_exists"].as_bool().ok_or_else(malformed)?;
        let size = entry["original_size"].as_u64().ok_or_else(malformed)?;
        let repair_size = entry["repair_size"].as_u64().ok_or_else(malformed)?;
        let encoded_tail = entry
            .get("original_tail")
            .and_then(Value::as_str)
            .ok_or_else(malformed)?;
        let encoded_payload = entry
            .get("payload")
            .and_then(Value::as_str)
            .ok_or_else(malformed)?;
        let tail = STANDARD.decode(encoded_tail).map_err(|_| malformed())?;
        let payload = STANDARD.decode(encoded_payload).map_err(|_| malformed())?;
        let original = if original_exists {
            if size.checked_sub(repair_size) != Some(tail.len() as u64) {
                return Err(malformed());
            }
            Some(AppendState {
                size,
                repair_size,
                tail,
            })
        } else {
            if size != 0 || repair_size != 0 || !tail.is_empty() {
                return Err(malformed());
            }
            None
        };
        return Ok(Undo::Append {
            path,
            raw_path,
            payload,
            original,
        });
    }
    // Require explicit `backup` and `staged` fields; omitted `backup` must never mean delete.
    if entry.get("backup").is_none() || entry.get("staged").is_none() {
        return Err(malformed());
    }
    let member = |field: &str, prefix: &str, required: bool| -> Result<Option<OsString>> {
        match entry.get(field) {
            None | Some(Value::Null) => {
                if required {
                    Err(malformed())
                } else {
                    Ok(None)
                }
            }
            Some(Value::String(name)) if name.is_empty() => {
                if required {
                    Err(malformed())
                } else {
                    Ok(None)
                }
            }
            Some(Value::String(name)) => {
                let name = project_fs::relative_path(name)?;
                let base = Path::new("logs/transactions").join(id);
                let file = name
                    .strip_prefix(base)
                    .ok()
                    .and_then(Path::file_name)
                    .filter(|_| name.components().count() == 4)
                    .filter(|name| name.to_str().is_some_and(|name| name.starts_with(prefix)))
                    .ok_or_else(|| {
                        Error::boundary("security-error: recovery file is outside its transaction")
                    })?;
                Ok(Some(file.to_owned()))
            }
            _ => Err(malformed()),
        }
    };
    let digest_field = |field: &str| -> Result<Option<String>> {
        match entry.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) if is_sha256(text) => Ok(Some(text.clone())),
            _ => Err(malformed()),
        }
    };
    let backup = member("backup", "backup-", false)?;
    let staged = member("staged", "staged-", true)?;
    let evidence = member("evidence", "evidence-", false)?;
    let backup_sha256 = digest_field("backup_sha256")?;
    let staged_sha256 = digest_field("staged_sha256")?;
    let corroboration = [staged, evidence].into_iter().flatten().collect();
    Ok(Undo::Replace {
        path,
        raw_path,
        backup,
        backup_sha256,
        staged_sha256,
        corroboration,
    })
}

fn hash_file_in(dir: &File, name: &Path) -> Result<String> {
    let file = project_fs::open_file(dir, name, false, false)?;
    Ok(crate::validation::terminal::sha256(file)?)
}

fn hash_target(root: &File, path: &Path) -> Result<Option<String>> {
    let Some((parent, name)) = project_fs::target(root, path, false)? else {
        return Ok(None);
    };
    let name = Path::new(name);
    if project_fs::metadata(&parent, name)?.is_none() {
        return Ok(None);
    }
    Ok(Some(hash_file_in(&parent, name)?))
}

impl Undo {
    fn path(&self) -> &Path {
        match self {
            Self::Replace { path, .. } | Self::Append { path, .. } => path,
        }
    }

    fn raw_path(&self) -> &str {
        match self {
            Self::Replace { raw_path, .. } | Self::Append { raw_path, .. } => raw_path,
        }
    }

    fn check(&self, root: &File, tx: &File) -> Result<()> {
        if let Some((parent, name)) = project_fs::target(root, self.path(), false)? {
            check_existing_regular(&parent, name)?;
        }
        if let Self::Replace {
            backup: Some(backup),
            ..
        } = self
        {
            check_existing_regular(tx, backup)?;
        }
        Ok(())
    }

    fn run(&self, root: &File, tx: &File, writes_resumed: bool) -> Result<()> {
        match self {
            Self::Replace {
                path,
                backup: Some(backup),
                backup_sha256,
                staged_sha256,
                ..
            } => {
                let current_sha = hash_target(root, path)?;
                if let Some(expected_backup) = backup_sha256.as_deref()
                    && current_sha.as_deref() == Some(expected_backup)
                {
                    // Already restored; replay is a no-op.
                    return Ok(());
                }
                let backup = Path::new(backup);
                let backup_meta = project_fs::metadata(tx, backup)?;
                let Some(backup_meta) = backup_meta else {
                    if backup_sha256.is_none() && !writes_resumed {
                        // Legacy journal: already restored by an earlier rollback attempt.
                        return Ok(());
                    }
                    return Err(Error::invalid(
                        "recovery backup is missing and target does not hold original bytes",
                    ));
                };
                if !backup_meta.is_file() {
                    return Err(Error::invalid("recovery backup is not a regular file"));
                }
                let actual_backup_sha = hash_file_in(tx, backup)?;
                if let Some(expected_backup) = backup_sha256.as_deref()
                    && actual_backup_sha != expected_backup
                {
                    return Err(Error::invalid(
                        "recovery backup does not match its recorded digest",
                    ));
                }
                if writes_resumed {
                    if current_sha.as_deref() == Some(actual_backup_sha.as_str()) {
                        return Ok(());
                    }
                    return Err(Error::invalid(
                        "recovery target cannot be rolled back after writes resumed beside quarantined journal",
                    ));
                }
                if let (Some(current), Some(expected_staged)) =
                    (current_sha.as_deref(), staged_sha256.as_deref())
                    && current != expected_staged
                    && current != actual_backup_sha
                {
                    return Err(Error::invalid(
                        "recovery target changed since the transaction; refusing to roll back over newer work",
                    ));
                }
                let (parent, name) =
                    project_fs::target(root, path, true)?.expect("creation allows missing parents");
                cap::rename(tx, backup, &parent, Path::new(name))?;
                project_fs::sync_directory(&parent)?;
                project_fs::sync_directory(tx)?;
            }
            Self::Append {
                path,
                payload,
                original: Some(original),
                ..
            } => {
                let Some((parent, name)) = project_fs::target(root, path, false)? else {
                    return Err(Error::invalid(
                        "append journal target is missing; refusing to recreate it",
                    ));
                };
                let mut file = project_fs::open_file(&parent, Path::new(name), true, false)?;
                let len = file.metadata()?.len();
                if len < original.repair_size {
                    return Err(Error::invalid(
                        "append journal refers to a missing log prefix",
                    ));
                }
                let suffix_size = len - original.repair_size;
                let max_expected = payload.len().max(original.tail.len()) as u64;
                if suffix_size > max_expected {
                    return Err(Error::invalid(
                        "append target changed since the transaction; refusing to roll back over newer work",
                    ));
                }
                file.seek(SeekFrom::Start(original.repair_size))?;
                let mut suffix = vec![0u8; suffix_size as usize];
                file.read_exact(&mut suffix)?;
                if writes_resumed {
                    if suffix == original.tail {
                        return Ok(());
                    }
                    return Err(Error::invalid(
                        "append target cannot be rolled back after writes resumed beside quarantined journal",
                    ));
                }
                if !payload.starts_with(&suffix) && !original.tail.starts_with(&suffix) {
                    return Err(Error::invalid(
                        "append target changed since the transaction; refusing to roll back over newer work",
                    ));
                }
                file.set_len(original.repair_size)?;
                file.seek(SeekFrom::Start(original.repair_size))?;
                file.write_all(&original.tail)?;
                file.set_len(original.size)?;
                file.sync_all()?;
                project_fs::sync_directory(&parent)?;
            }
            Self::Replace {
                path,
                backup: None,
                staged_sha256,
                corroboration,
                ..
            } => {
                let Some((parent, name)) = project_fs::target(root, path, false)? else {
                    return Ok(());
                };
                let name = Path::new(name);
                if project_fs::metadata(&parent, name)?.is_none() {
                    return Ok(());
                }
                if writes_resumed {
                    return Err(Error::invalid(
                        "recovery target cannot be deleted after writes resumed beside quarantined journal",
                    ));
                }
                let mut corroboration_sha = None;
                for candidate in corroboration {
                    let candidate_path = Path::new(candidate);
                    if project_fs::metadata(tx, candidate_path)?.is_some_and(|meta| meta.is_file())
                    {
                        corroboration_sha = Some(hash_file_in(tx, candidate_path)?);
                        break;
                    }
                }
                let Some(corroboration_sha) = corroboration_sha else {
                    return Err(Error::invalid(
                        "recovery staged/evidence file is missing; refusing to delete",
                    ));
                };
                if let Some(expected_staged) = staged_sha256.as_deref()
                    && corroboration_sha != expected_staged
                {
                    return Err(Error::invalid(
                        "recovery staged/evidence file does not match its recorded digest",
                    ));
                }
                let expected = staged_sha256.as_deref().unwrap_or(&corroboration_sha);
                let current = hash_file_in(&parent, name)?;
                if current != expected {
                    return Err(Error::invalid(
                        "recovery target changed since the transaction; refusing to delete newer work",
                    ));
                }
                remove(&parent, name)?;
                project_fs::sync_directory(&parent)?;
            }
            Self::Append {
                path,
                payload,
                original: None,
                ..
            } => {
                let Some((parent, name)) = project_fs::target(root, path, false)? else {
                    return Ok(());
                };
                let name = Path::new(name);
                let Some(meta) = project_fs::metadata(&parent, name)? else {
                    return Ok(());
                };
                if !meta.is_file() {
                    return Err(Error::invalid(
                        "transaction recovery requires a regular file",
                    ));
                }
                if writes_resumed {
                    return Err(Error::invalid(
                        "append target cannot be deleted after writes resumed beside quarantined journal",
                    ));
                }
                if meta.len() > payload.len() as u64 {
                    return Err(Error::invalid(
                        "append target changed since the transaction; refusing to roll back over newer work",
                    ));
                }
                let file = project_fs::open_file(&parent, name, false, false)?;
                let mut current = Vec::new();
                file.take(payload.len() as u64 + 1)
                    .read_to_end(&mut current)?;
                if !payload.starts_with(&current) {
                    return Err(Error::invalid(
                        "append target changed since the transaction; refusing to roll back over newer work",
                    ));
                }
                remove(&parent, name)?;
                project_fs::sync_directory(&parent)?;
            }
        }
        Ok(())
    }
}

fn check_existing_regular(dir: &File, name: &OsStr) -> Result<()> {
    if project_fs::metadata(dir, Path::new(name))?.is_some_and(|metadata| !metadata.is_file()) {
        return Err(Error::invalid(
            "transaction recovery requires a regular file",
        ));
    }
    Ok(())
}

fn remove(dir: &File, name: &Path) -> io::Result<()> {
    match cap::remove_file(dir, name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
