//! Native Comic Sol Studio gateway boundary.
//!
//! Exposes a pinned, root-scoped local engine adapter over both a Rust API
//! (`StudioGateway`) and a line-delimited JSON stdio transport
//! (`comic-sol studio --root <abs_data_root>`).
//!
//! Security boundary:
//! - Requires an existing or creatable absolute host data root with no symlinks.
//! - Pins `projects/`, `staging/`, and `project-exports/` via `cap-primitives`
//!   directory handles so binary rasters, archives, and PDFs never traverse
//!   arbitrary host paths or exceed the 2 MiB JSON frame limit.
//! - The caller (Studio backend) remains responsible for authentication,
//!   owner authorization, SQLite revision tracking, and credential brokering.
//! - Never accepts provider credentials or browser-supplied filesystem paths.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cap_primitives::fs as cap;
use image::{ColorType, ImageFormat, Rgb, RgbImage, imageops};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result, contract};
use crate::finalize::raster::{self, MAX_PIXELS, RasterError};
use crate::mcp::lifecycle;
use crate::page_quality;
use crate::project_fs::{self, LOCK_NAME, LockedProject, ProjectLock};
use crate::recovery::{Change, publish};
use crate::resume::timestamp;
use crate::skill_commands::{normalization, repair as skill_repair, review as skill_review};
use crate::validation::{
    self, Stage, artifact, bytes_hash, character, handoff, is_panel, items, panels, repair,
};
use crate::{archive, finalize, init, manifest};

const PROTOCOL_VERSION: &str = "1.0";
const MAX_RASTER_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SOURCE_BYTES: usize = 200 * 1024;
const MAX_TOTAL_COMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_WARNING_CHARS: usize = 500;
const MAX_FILES: usize = 100_000;
const MAX_DEPTH: usize = 128;
const DEFAULT_GEN_DIMENSION: u64 = 1024;

const PLAN_FIELDS: [(&str, &str); 4] = [
    ("storyPlan", "plan/story-plan.json"),
    ("characterBible", "plan/character-bible.json"),
    ("storyboard", "plan/storyboard.json"),
    ("visualIdentityPack", "plan/character-identity-pack.json"),
];

/// Pinned local gateway for Comic Sol Studio.
pub struct StudioGateway {
    #[allow(dead_code)]
    data_root: PathBuf,
    projects: File,
    staging: File,
    exports: File,
}

impl StudioGateway {
    /// Open and pin a host-owned Studio data root (`projects/`, `staging/`, `project-exports/`).
    pub fn open(data_root: &Path) -> std::result::Result<Self, Value> {
        Self::open_inner(data_root).map_err(|err| error_envelope(&Value::Null, err))
    }

    fn open_inner(data_root: &Path) -> Result<Self> {
        if !data_root.is_absolute() {
            return Err(Error::invalid("studio data root must be an absolute path"));
        }
        fs::create_dir_all(data_root)?;
        let canonical = fs::canonicalize(data_root)?;
        let root = project_fs::project_root(&canonical)?;
        let open_child = |name: &str| -> Result<File> {
            let leaf = Path::new(name);
            if project_fs::metadata(&root, leaf)?.is_none() {
                match cap::create_dir(&root, leaf, &cap::DirOptions::new()) {
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    res => res?,
                }
            }
            project_fs::open_dir(&root, leaf)
        };
        let projects = open_child("projects")?;
        let staging = open_child("staging")?;
        let exports = open_child("project-exports")?;
        Ok(Self {
            data_root: canonical,
            projects,
            staging,
            exports,
        })
    }

    /// Execute one Studio operation with JSON parameters.
    pub fn dispatch(&self, op: &str, params: &Value) -> std::result::Result<Value, Value> {
        self.dispatch_inner(op, params)
            .map_err(|err| error_envelope(&Value::Null, err))
    }

    fn dispatch_inner(&self, op: &str, params: &Value) -> Result<Value> {
        if !params.is_object() {
            return Err(Error::invalid("studio params must be a JSON object"));
        }
        match op {
            "studio.meta" => Ok(meta_payload()),
            "narrative.check_secret" => {
                let text = req_str(params, "text")?;
                Ok(json!({ "has_secret": validation::has_secret(text) }))
            }
            "project.create" => self.project_create(params),
            "project.import" => self.project_import(params),
            "project.snapshot" => self.project_snapshot(params),
            "project.state_digest" => self.project_state_digest(params),
            "project.planning_input" => self.project_planning_input(params),
            "project.read_plan" => self.project_read_plan(params),
            "project.update_plan" => self.project_update_plan(params),
            "project.run_qa" => self.project_run_qa(params),
            "project.migrate_schema" => self.project_migrate_schema(params),
            "handoff.prepare" => self.handoff_prepare(params),
            "handoff.inspect" => self.handoff_inspect(params),
            "handoff.submit_raster" => self.handoff_submit_raster(params),
            "handoff.record_failure" => self.handoff_record_failure(params),
            "handoff.accepted_raster" => self.handoff_accepted_raster(params),
            "handoff.committed_promotion" => self.handoff_committed_promotion(params),
            "review.panel_input" => self.review_panel_input(params),
            "review.publish_panel" => self.review_publish_panel(params),
            "pages.prepare" => self.pages_prepare(params),
            "review.page_input" => self.review_page_input(params),
            "review.publish_page" => self.review_publish_page(params),
            "review.migrate_page" => self.review_migrate_page(params),
            "project.finalize" => self.project_finalize(params),
            "project.export" => self.project_export(params),
            "raster.validate" => self.raster_validate(params),
            "raster.normalize" => self.raster_normalize(params),
            _ => Err(Error::invalid(format!("unknown studio operation: {op}"))),
        }
    }

    /// Parse and execute one bounded JSON request frame `{"id": ..., "op": ..., "params": {...}}`.
    pub fn handle_frame(&self, frame: &[u8]) -> Value {
        if frame.len() > contract::MAX_JSON_BYTES {
            return error_envelope(&Value::Null, Error::limit("the Studio JSON frame limit"));
        }
        let invalid =
            || error_envelope(&Value::Null, Error::invalid("invalid Studio JSON request"));
        let Ok(text) = std::str::from_utf8(frame) else {
            return invalid();
        };
        let request = match manifest::parse_document(text, "studio request") {
            Ok(value) if value.is_object() => value,
            Err(error) if error.code() == "CS-SEC-002" => {
                return error_envelope(&Value::Null, error);
            }
            _ => return invalid(),
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let Some(op) = request.get("op").and_then(Value::as_str) else {
            return error_envelope(&id, Error::invalid("studio request requires string 'op'"));
        };
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        match self.dispatch_inner(op, &params) {
            Ok(data) => json!({
                "id": id,
                "ok": true,
                "data": data,
                "error": null,
            }),
            Err(error) => error_envelope(&id, error),
        }
    }

    fn open_project_dir(&self, storage_name: &str) -> Result<(File, String)> {
        let parts = validate_storage_name(storage_name)?;
        let mut dir = self.projects.try_clone()?;
        for part in &parts {
            let leaf = Path::new(part);
            let meta = project_fs::metadata(&dir, leaf)?;
            if !meta.is_some_and(|m| m.is_dir()) {
                return Err(Error::invalid("project directory does not exist"));
            }
            dir = project_fs::open_dir(&dir, leaf)?;
        }
        let mut budget = MAX_FILES;
        scan_no_symlinks(&dir, &mut budget, 0)?;
        if !project_fs::metadata(&dir, Path::new("project.json"))?.is_some_and(|m| m.is_file()) {
            return Err(Error::boundary(
                "security-error: project directory is not an initialized Comic Sol project",
            ));
        }
        let leaf = parts.last().expect("storage leaf").clone();
        Ok((dir, leaf))
    }

    fn lock_project(
        &self,
        storage_name: &str,
        timeout_secs: u64,
    ) -> Result<(LockedProject, String)> {
        let (dir, leaf) = self.open_project_dir(storage_name)?;
        let locked = LockedProject::from_root(dir, true, Duration::from_secs(timeout_secs))?;
        Ok((locked, leaf))
    }

    fn ensure_container(&self, container: Option<&str>) -> Result<(File, Option<String>)> {
        let Some(name) = container else {
            return Ok((self.projects.try_clone()?, None));
        };
        validate_safe_segment(name, "container")?;
        let leaf = Path::new(name);
        if project_fs::metadata(&self.projects, leaf)?.is_none() {
            match cap::create_dir(&self.projects, leaf, &cap::DirOptions::new()) {
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                res => res?,
            }
        }
        let dir = project_fs::open_dir(&self.projects, leaf)?;
        Ok((dir, Some(name.to_owned())))
    }

    fn open_staging_read(&self, filename: &str) -> Result<File> {
        validate_safe_filename(filename, "staging filename")?;
        let leaf = Path::new(filename);
        let meta = project_fs::metadata(&self.staging, leaf)?;
        if !meta.is_some_and(|m| m.is_file()) {
            return Err(Error::invalid("staging file does not exist"));
        }
        project_fs::open_file(&self.staging, leaf, false, false)
    }

    fn read_staging_bytes(&self, filename: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let file = self.open_staging_read(filename)?;
        if file.metadata()?.len() > max_bytes {
            return Err(Error::limit(format!(
                "the file size limit of {max_bytes} bytes"
            )));
        }
        let mut bytes = Vec::new();
        file.take(max_bytes + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > max_bytes {
            return Err(Error::limit(format!(
                "the file size limit of {max_bytes} bytes"
            )));
        }
        Ok(bytes)
    }

    fn write_staging_bytes(&self, filename: &str, bytes: &[u8]) -> Result<()> {
        validate_safe_filename(filename, "staging output filename")?;
        let leaf = Path::new(filename);
        if let Some(meta) = project_fs::metadata(&self.staging, leaf)?
            && !meta.is_file()
        {
            return Err(Error::invalid("staging output must be a regular file"));
        }
        project_fs::atomic_write(&self.staging, leaf, bytes)
    }

    fn project_create(&self, params: &Value) -> Result<Value> {
        let container = params.get("container").and_then(Value::as_str);
        let (parent, container_name) = self.ensure_container(container)?;
        let created = init::from_mcp(&parent, params)?;
        let engine_id = created["project_id"]
            .as_str()
            .ok_or_else(|| Error::invalid("project initialization failed"))?;
        let storage_name = match container_name {
            Some(c) => format!("{c}/{engine_id}"),
            None => engine_id.to_owned(),
        };
        let (locked, leaf) = self.lock_project(&storage_name, 10)?;
        let snap = snapshot_from_root(locked.root(), &leaf)?;
        let state = engine_state_digest(locked.root())?;
        Ok(json!({
            "storage_name": storage_name,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn project_import(&self, params: &Value) -> Result<Value> {
        let archive_name = req_str(params, "staging_archive")?;
        if !archive_name.ends_with(archive::SUFFIX) {
            return Err(Error::archive("unsupported project archive format"));
        }
        let container = params.get("container").and_then(Value::as_str);
        let (parent, container_name) = self.ensure_container(container)?;
        let mut source = self.open_staging_read(archive_name)?;
        let engine_id = archive::import_from_file(&mut source, &parent)?;
        let storage_name = match container_name {
            Some(c) => format!("{c}/{engine_id}"),
            None => engine_id,
        };
        let (locked, leaf) = self.lock_project(&storage_name, 10)?;
        let snap = snapshot_from_root(locked.root(), &leaf)?;
        let state = engine_state_digest(locked.root())?;
        Ok(json!({
            "storage_name": storage_name,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    /// Strictly read-only snapshot: NEVER creates `.comic-sol.lock` and NEVER mutates disk.
    fn project_snapshot(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (root, leaf) = self.open_project_dir(storage_name)?;
        snapshot_from_root(&root, &leaf)
    }

    fn project_state_digest(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (locked, leaf) = self.lock_project(storage_name, 10)?;
        let snap = snapshot_from_root(locked.root(), &leaf)?;
        let state = engine_state_digest(locked.root())?;
        Ok(json!({
            "engine_state": state,
            "snapshot": snap,
        }))
    }

    fn project_planning_input(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (root, _leaf) = self.open_project_dir(storage_name)?;
        let _lock = if project_fs::entry_exists(&root, Path::new(LOCK_NAME))? {
            ProjectLock::read_only(&root)?
        } else {
            None
        };
        let project = manifest::read_project(&root, true)?;
        let request = validation::read_value(&root, "source/request.json")?
            .filter(Value::is_object)
            .ok_or_else(|| Error::invalid("planning input is invalid"))?;
        let source_bytes =
            read_contained_bytes(&root, "source/input.txt", MAX_SOURCE_BYTES as u64)?;
        let source = std::str::from_utf8(&source_bytes)
            .map_err(|_| Error::invalid("planning source is not UTF-8"))?;
        let title = project["title"]
            .as_str()
            .ok_or_else(|| Error::invalid("planning input is invalid"))?;
        let language = request["language"]
            .as_str()
            .ok_or_else(|| Error::invalid("planning input is invalid"))?;
        let page_count = project["settings"]["page_count"]
            .as_u64()
            .ok_or_else(|| Error::invalid("planning input is invalid"))?;
        Ok(json!({
            "title": title,
            "source": source,
            "language": language,
            "page_count": page_count,
        }))
    }

    fn project_read_plan(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (locked, leaf) = self.lock_project(storage_name, 10)?;
        let root = locked.root();
        let snap = snapshot_from_root(root, &leaf)?;
        let plan = plan_summary(root)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "snapshot": snap,
            "plan": plan,
            "engine_state": state,
        }))
    }

    fn project_update_plan(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let plan_obj = params
            .get("plan")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                Error::invalid("Plan request must contain the complete canonical envelope")
            })?;
        if plan_obj.len() != PLAN_FIELDS.len()
            || !PLAN_FIELDS
                .iter()
                .all(|(key, _)| plan_obj.contains_key(*key))
        {
            return Err(Error::invalid(
                "Plan request must contain the complete canonical envelope",
            ));
        }

        let (locked, leaf) = self.lock_project(storage_name, 30)?;
        let root = locked.root();
        let existing: Vec<bool> = PLAN_FIELDS
            .iter()
            .map(|(_, rel)| artifact(root, rel).map(|opt| opt.is_some()))
            .collect::<Result<_>>()?;
        let first_plan = !existing.iter().any(|&present| present);
        if !first_plan && !existing.iter().all(|&present| present) {
            return Err(Error::invalid(
                "Plan update requires a complete canonical artifact set",
            ));
        }

        let mut docs: BTreeMap<&str, Value> = BTreeMap::new();
        for &(field, rel) in &PLAN_FIELDS {
            let text = plan_obj[field]
                .as_str()
                .ok_or_else(|| Error::invalid("Plan document must be JSON text"))?;
            let value = manifest::parse_document(text, rel)?;
            if !value.is_object() {
                return Err(Error::invalid("Plan document must contain a JSON object"));
            }
            docs.insert(field, value);
        }
        let story = &docs["storyPlan"];
        let characters = &docs["characterBible"];
        let board = &docs["storyboard"];
        let identity_pack = &docs["visualIdentityPack"];

        validation::plan_inputs(story, characters, board)?;
        let (pack_issues, pack_valid) =
            character::pack_issues(root, identity_pack, characters, false);
        if !pack_valid || !pack_issues.is_empty() {
            return Err(Error::invalid("Plan candidate failed canonical validation"));
        }

        let mut project = manifest::read_project(root, false)?;
        let pages = items(&board["pages"]);
        let panel_ids: Vec<String> = pages
            .iter()
            .flat_map(|page| items(&page["panels"]))
            .filter_map(|panel| panel["id"].as_str().map(str::to_owned))
            .collect();
        if project["settings"]["page_count"].as_u64() != Some(pages.len() as u64) {
            return Err(Error::invalid(
                "storyboard page count does not match project settings",
            ));
        }
        if !first_plan {
            if project["settings"]["panel_count"].as_u64() != Some(panel_ids.len() as u64) {
                return Err(Error::invalid(
                    "storyboard panel count does not match project settings",
                ));
            }
            let manifest_panels: Vec<&str> = items(&project["panels"])
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let panel_refs: Vec<&str> = panel_ids.iter().map(String::as_str).collect();
            if manifest_panels != panel_refs {
                return Err(Error::invalid(
                    "storyboard panel order does not match the project manifest",
                ));
            }
        }

        let payloads: BTreeMap<&str, Vec<u8>> = PLAN_FIELDS
            .iter()
            .map(|&(field, _)| (field, manifest::canonical(&docs[field])))
            .collect();
        let mut changed = false;

        if first_plan {
            if project["status"] != "INIT"
                || !project["artifacts"]
                    .as_object()
                    .is_some_and(serde_json::Map::is_empty)
                || !project["settings"].is_object()
            {
                return Err(Error::invalid(
                    "first Plan requires a newly initialized canonical project",
                ));
            }
            let mut changes = Vec::new();
            for &(field, rel) in &PLAN_FIELDS {
                changes.push(Change::Replace(rel.to_owned(), payloads[field].clone()));
            }
            for ch in items(&characters["characters"]) {
                if let Some(id) = ch["id"].as_str() {
                    let mut body = String::from(
                        "Create a clean turnaround reference for this approved character.\n",
                    );
                    body.push_str(std::str::from_utf8(&manifest::compact(ch)).unwrap_or("{}"));
                    body.push('\n');
                    changes.push(Change::Replace(
                        format!("prompts/references/{id}.txt"),
                        body.into_bytes(),
                    ));
                }
            }
            for page in pages {
                for panel in items(&page["panels"]) {
                    if let Some(id) = panel["id"].as_str() {
                        let mut body =
                            String::from("Create this approved comic panel without lettering.\n");
                        body.push_str(
                            std::str::from_utf8(&manifest::compact(panel)).unwrap_or("{}"),
                        );
                        body.push('\n');
                        changes.push(Change::Replace(
                            format!("prompts/panels/{id}.txt"),
                            body.into_bytes(),
                        ));
                    }
                }
            }
            project["settings"]["panel_count"] = (panel_ids.len() as u64).into();
            project["panels"] = json!(panel_ids);
            project["artifacts"] = json!({
                "story_plan": {
                    "path": "plan/story-plan.json",
                    "sha256": bytes_hash(&payloads["storyPlan"]),
                },
                "character_bible": {
                    "path": "plan/character-bible.json",
                    "sha256": bytes_hash(&payloads["characterBible"]),
                },
                "storyboard": {
                    "path": "plan/storyboard.json",
                    "sha256": bytes_hash(&payloads["storyboard"]),
                },
            });
            project["status"] = "STORYBOARDED".into();
            project["updated_at"] = timestamp().into();
            validation::bound_manifest(&project)?;
            changes.push(Change::Replace(
                "project.json".into(),
                manifest::canonical(&project),
            ));
            publish(&locked, "studio-plan-update", changes)?;
            finalize::record_stage(&locked, &project, "planning")?;
            finalize::record_stage(&locked, &project, "storyboard")?;
            changed = true;
        } else {
            let mut changed_fields = Vec::new();
            for &(field, rel) in &PLAN_FIELDS {
                let current = read_contained_bytes(root, rel, contract::MAX_JSON_BYTES as u64)?;
                if current != payloads[field] {
                    changed_fields.push((field, rel));
                }
            }
            if !changed_fields.is_empty() {
                let (mut changes, _removed) =
                    lifecycle::invalidate_changes(root, &mut project, "planning")?;
                for (field, rel) in changed_fields {
                    changes.push(Change::Replace(rel.to_owned(), payloads[field].clone()));
                }
                publish(&locked, "studio-plan-update", changes)?;
                changed = true;
            }
        }

        let snap = snapshot_from_root(root, &leaf)?;
        let plan = plan_summary(root)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "changed": changed,
            "snapshot": snap,
            "plan": plan,
            "engine_state": state,
        }))
    }

    fn project_run_qa(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let stage_name = params.get("stage").and_then(Value::as_str).unwrap_or("all");
        let stage = Stage::parse(stage_name)
            .ok_or_else(|| Error::invalid(format!("unknown validation stage: {stage_name}")))?;
        let (locked, leaf) = self.lock_project(storage_name, 30)?;
        let root = locked.root();
        let issues = validation::inspect_locked(root, stage)?;
        let valid = items(&issues).is_empty();
        let snap = snapshot_from_root(root, &leaf)?;
        let plan = plan_summary(root)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "qa": {
                "valid": valid,
                "issues": issues,
            },
            "snapshot": snap,
            "plan": plan,
            "engine_state": state,
        }))
    }

    fn project_migrate_schema(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (locked, leaf) = self.lock_project(storage_name, 10)?;
        let (migrated, changed) = manifest::migrate_project_locked(&locked)?;
        let snap = snapshot_from_root(locked.root(), &leaf)?;
        let state = engine_state_digest(locked.root())?;
        Ok(json!({
            "migrated": changed,
            "schema_version": migrated["schema_version"],
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn handoff_prepare(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (locked, leaf) = self.lock_project(storage_name, 30)?;
        let root = locked.root();
        let project = manifest::read_project(root, true)?;
        if matches!(
            project["status"].as_str(),
            Some("INIT" | "PLANNED" | "SCRIPTED")
        ) {
            return Err(Error::invalid(
                "generation requires canonical planning and storyboard stages to be rebuilt",
            ));
        }
        let prepared = handoff::prepare_locked(&locked)?;
        let inspection = handoff::inspect_locked(root)?;
        let bindings = handoff::agent_bindings_locked(root)?;
        let mut ready_requests = Vec::new();
        for descriptor in items(&inspection["jobs"]) {
            if descriptor["status"] != "ready" {
                continue;
            }
            let rel = descriptor["path"]
                .as_str()
                .ok_or_else(|| Error::invalid("generation job path is invalid"))?;
            let job = validation::read_value(root, rel)?
                .filter(Value::is_object)
                .ok_or_else(|| Error::invalid("generation job is invalid"))?;
            let job_id = job["job_id"]
                .as_str()
                .ok_or_else(|| Error::invalid("generation job identity is invalid"))?;
            let prompt_path = job["prompt_path"]
                .as_str()
                .ok_or_else(|| Error::invalid("generation job identity is invalid"))?;
            let prompt_bytes = read_contained_bytes(root, prompt_path, MAX_RASTER_BYTES)?;
            let prompt = std::str::from_utf8(&prompt_bytes)
                .map_err(|_| Error::invalid("generation prompt must be UTF-8"))?;
            let refs = items(&job["references"]);
            let (width, height) = if job["requested_dimensions"].is_object() {
                let w = job["requested_dimensions"]["width"]
                    .as_u64()
                    .ok_or_else(|| Error::invalid("generation job dimensions are invalid"))?;
                let h = job["requested_dimensions"]["height"]
                    .as_u64()
                    .ok_or_else(|| Error::invalid("generation job dimensions are invalid"))?;
                (w, h)
            } else {
                (DEFAULT_GEN_DIMENSION, DEFAULT_GEN_DIMENSION)
            };
            let mut caps = vec!["text_to_image"];
            if !refs.is_empty() {
                caps.push("reference_images");
            }
            if job["requested_dimensions"].is_object() {
                caps.push("custom_dimensions");
            }
            let job_sha = bindings
                .as_ref()
                .and_then(|b| b["jobs"][job_id].as_str())
                .unwrap_or_default();
            let scope_sha = bindings
                .as_ref()
                .and_then(|b| b["locked_scope_sha256"].as_str())
                .unwrap_or_default();
            ready_requests.push(json!({
                "job_id": job_id,
                "subject_kind": job["subject_kind"],
                "subject_id": job["subject_id"],
                "prompt": prompt,
                "references": refs,
                "width": width,
                "height": height,
                "required_capabilities": caps,
                "job_sha256": job_sha,
                "locked_scope_sha256": scope_sha,
            }));
        }
        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "changed": prepared["changed"],
            "prepared": prepared,
            "inspection": inspection,
            "agent_bindings": bindings,
            "ready_requests": ready_requests,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn handoff_inspect(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (locked, leaf) = self.lock_project(storage_name, 10)?;
        let root = locked.root();
        let inspection = handoff::inspect_locked(root)?;
        let bindings = handoff::agent_bindings_locked(root)?;
        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "inspection": inspection,
            "agent_bindings": bindings,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn handoff_submit_raster(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let job_id = req_str(params, "job_id")?;
        let staging_raster = req_str(params, "staging_raster")?;
        let media_type = params
            .get("media_type")
            .and_then(Value::as_str)
            .unwrap_or("image/png");
        if media_type != "image/png" {
            return Err(Error::invalid(
                "handoff raster media type must be image/png",
            ));
        }
        let caps = params
            .get("capabilities_used")
            .and_then(Value::as_object)
            .ok_or_else(|| Error::invalid("raster capability metadata is invalid"))?;
        let flag = |key: &str| -> Result<bool> {
            caps.get(key)
                .and_then(Value::as_bool)
                .ok_or_else(|| Error::invalid("raster capability metadata is invalid"))
        };
        if caps.len() != 3 {
            return Err(Error::invalid("raster capability metadata is invalid"));
        }
        let used_dimensions = flag("dimensions")?;
        let used_localized_edit = flag("localized_edit")?;
        let used_reference_images = flag("reference_images")?;
        let bytes = self.read_staging_bytes(staging_raster, MAX_RASTER_BYTES)?;

        let (locked, leaf) = self.lock_project(storage_name, 60)?;
        let root = locked.root();
        let inspection = handoff::inspect_locked(root)?;
        let state_entry = items(&inspection["jobs"])
            .iter()
            .find(|item| item["job_id"] == job_id)
            .ok_or_else(|| {
                Error::handoff_result(
                    "invalid handoff contract: job_id: does not name a current handoff job".into(),
                )
            })?;
        let attempt = params
            .get("attempt")
            .and_then(Value::as_u64)
            .or_else(|| state_entry["next_attempt"].as_u64())
            .unwrap_or_else(|| state_entry["attempts_used"].as_u64().unwrap_or(0).max(1));
        let subject_kind = state_entry["subject_kind"].as_str().unwrap_or_default();
        let subject_id = state_entry["subject_id"].as_str().unwrap_or_default();
        let executor_kind = params
            .get("executor_kind")
            .and_then(Value::as_str)
            .unwrap_or("external-tool");
        let executor_id = params
            .get("executor_id")
            .and_then(Value::as_str)
            .unwrap_or("comic-sol-web");

        let accepted = handoff::submit_result_locked(
            &locked,
            handoff::SubmitInput {
                job_id,
                attempt,
                success: true,
                category: None,
                executor_id: Some(executor_id),
                executor_kind: Some(executor_kind),
                provider: params.get("provider").and_then(Value::as_str),
                model: params.get("model").and_then(Value::as_str),
                used_dimensions,
                used_localized_edit,
                used_reference_images,
                approve_reference: subject_kind == "reference",
                raster_bytes: Some(&bytes),
            },
        )?;
        let mut promoted_path = Value::Null;
        if subject_kind == "panel" {
            let raster_path = accepted["raster_path"]
                .as_str()
                .ok_or_else(|| Error::invalid("accepted panel result binding is invalid"))?;
            promoted_path = lifecycle::promote(&locked, subject_id, raster_path)?;
        }
        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "duplicate": accepted["duplicate"],
            "accepted": accepted,
            "promoted_path": promoted_path,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn handoff_record_failure(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let job_id = req_str(params, "job_id")?;
        let attempt = params
            .get("attempt")
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .ok_or_else(|| Error::invalid("attempt must be a positive integer"))?;
        let category = req_str(params, "category")?;
        let caps = params.get("capabilities_used");
        let (locked, leaf) = self.lock_project(storage_name, 30)?;
        let recorded = handoff::submit_result_locked(
            &locked,
            handoff::SubmitInput {
                job_id,
                attempt,
                success: false,
                category: Some(category),
                executor_id: Some(
                    params
                        .get("executor_id")
                        .and_then(Value::as_str)
                        .unwrap_or("comic-sol-web"),
                ),
                executor_kind: Some(
                    params
                        .get("executor_kind")
                        .and_then(Value::as_str)
                        .unwrap_or("external-tool"),
                ),
                provider: params.get("provider").and_then(Value::as_str),
                model: params.get("model").and_then(Value::as_str),
                used_dimensions: caps.is_some_and(|c| c["dimensions"] == true),
                used_localized_edit: caps.is_some_and(|c| c["localized_edit"] == true),
                used_reference_images: caps.is_some_and(|c| c["reference_images"] == true),
                approve_reference: false,
                raster_bytes: None,
            },
        )?;
        let snap = snapshot_from_root(locked.root(), &leaf)?;
        let state = engine_state_digest(locked.root())?;
        Ok(json!({
            "recorded": recorded,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn handoff_accepted_raster(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let job_id = req_str(params, "job_id")?;
        let staging_output = req_str(params, "staging_output")?;
        let (locked, _) = self.lock_project(storage_name, 30)?;
        let (payload, sha256) = handoff::accepted_raster_locked(locked.root(), job_id)?;
        let size_bytes = payload.len();
        self.write_staging_bytes(staging_output, &payload)?;
        Ok(json!({
            "staging_output": staging_output,
            "media_type": "image/png",
            "sha256": sha256,
            "size_bytes": size_bytes,
        }))
    }

    fn handoff_committed_promotion(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let job_id = req_str(params, "job_id")?;
        let expected_checksum = req_str(params, "expected_checksum")?;
        let (locked, _) = self.lock_project(storage_name, 10)?;
        let found = handoff::committed_promotion_locked(locked.root(), job_id, expected_checksum)?;
        Ok(json!({
            "committed": found.is_some(),
            "details": found,
        }))
    }

    fn review_panel_input(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let panel_id = req_str(params, "panel_id")?;
        if !is_panel(panel_id) {
            return Err(Error::invalid("panel ID is invalid"));
        }
        let (locked, _) = self.lock_project(storage_name, 30)?;
        let root = locked.root();
        let board = validation::read_value(root, "plan/storyboard.json")?
            .filter(Value::is_object)
            .ok_or_else(|| Error::invalid("storyboard is missing"))?;
        let all_panels: Vec<&Value> = items(&board["pages"])
            .iter()
            .flat_map(|page| items(&page["panels"]))
            .collect();
        let pos = all_panels
            .iter()
            .position(|p| p["id"] == panel_id)
            .ok_or_else(|| Error::invalid("panel is absent from the current storyboard"))?;
        let panel = all_panels[pos];
        let mut context = skill_review::context_locked(root, panel_id)?;
        let raw_path = format!("panels/raw/{panel_id}.png");
        let raw_bytes = read_contained_bytes(root, &raw_path, MAX_RASTER_BYTES)?;
        let raw_sha256 = bytes_hash(&raw_bytes);
        let generated_sfx: Vec<&Value> = items(&panel["text"])
            .iter()
            .filter(|t| t["kind"] == "sfx" && t["render_mode"] != "deterministic-lettering")
            .collect();
        let mut adjacent = Vec::new();
        if pos > 0 {
            adjacent.push(all_panels[pos - 1]);
        }
        if pos + 1 < all_panels.len() {
            adjacent.push(all_panels[pos + 1]);
        }
        if let Some(obj) = context.as_object_mut() {
            obj.insert("panel".into(), panel.clone());
            obj.insert(
                "requested_dimensions".into(),
                json!({
                    "width": panel["rect"]["width"],
                    "height": panel["rect"]["height"],
                }),
            );
            obj.insert("generated_sfx".into(), json!(generated_sfx));
            obj.insert("adjacent_panels".into(), json!(adjacent));
            obj.insert("raw_path".into(), raw_path.clone().into());
            obj.insert("raw_sha256".into(), raw_sha256.clone().into());
        }
        let mut staged = Value::Null;
        if let Some(staging_output) = params.get("staging_output").and_then(Value::as_str) {
            self.write_staging_bytes(staging_output, &raw_bytes)?;
            staged = staging_output.into();
        }
        Ok(json!({
            "subject_kind": "panel",
            "subject_id": panel_id,
            "raw_path": raw_path,
            "raw_sha256": raw_sha256,
            "staging_output": staged,
            "check_ids": panels::IDS,
            "context": context,
        }))
    }

    fn review_publish_panel(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let panel_id = req_str(params, "panel_id")?;
        if !is_panel(panel_id) {
            return Err(Error::invalid("panel ID is invalid"));
        }
        let mut checks = params
            .get("checks")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| Error::invalid("visual review checks must be an array"))?;
        let categories = panels::check_categories(&Value::Array(checks.clone()), panels::IDS);
        if !categories.is_empty() {
            return Err(Error::invalid(format!(
                "visual review checks are invalid: {}",
                categories.into_iter().collect::<Vec<_>>().join(", ")
            )));
        }

        let (locked, leaf) = self.lock_project(storage_name, 120)?;
        let root = locked.root();
        let board = validation::read_value(root, "plan/storyboard.json")?
            .filter(Value::is_object)
            .ok_or_else(|| Error::invalid("storyboard is missing"))?;
        let panel = items(&board["pages"])
            .iter()
            .flat_map(|page| items(&page["panels"]))
            .find(|p| p["id"] == panel_id)
            .ok_or_else(|| Error::invalid("panel is absent from the current storyboard"))?;
        let width = panel["rect"]["width"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| Error::invalid("storyboard panel width is invalid"))?;
        let height = panel["rect"]["height"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| Error::invalid("storyboard panel height is invalid"))?;

        let method = checks[0]["method"]
            .as_str()
            .ok_or_else(|| Error::invalid("visual review method is missing"))?
            .to_owned();
        let reviewer = checks[0]["reviewer"]
            .as_str()
            .ok_or_else(|| Error::invalid("visual review reviewer is missing"))?
            .to_owned();
        let context = skill_review::context_locked(root, panel_id)?;
        let assessments = params
            .get("character_assessments")
            .cloned()
            .unwrap_or_else(|| json!([]));
        if !items(&context["characters"]).is_empty() {
            checks[0] = skill_review::build_check(&context, &assessments, &method, &reviewer)?;
        } else if !items(&assessments).is_empty() {
            return Err(Error::invalid(
                "character-free panel cannot contain trait assessments",
            ));
        }

        for check in &checks {
            if !repair::region_issues(check).is_empty() {
                return Err(Error::invalid("visual review defect regions are invalid"));
            }
        }
        let has_failure = checks
            .iter()
            .any(|c| c["result"] == "fail" && c["severity"] == "error");
        let warnings: Vec<String> = checks
            .iter()
            .filter(|c| c["result"] == "warning" || c["severity"] == "warning")
            .filter_map(|c| c["evidence"].as_str().map(str::to_owned))
            .collect();
        for w in &warnings {
            validate_warning_text(w)?;
        }

        let decision = if has_failure {
            "regenerate"
        } else if !warnings.is_empty() {
            "accept-warning"
        } else {
            "accept"
        };
        let reviewed_at = params
            .get("reviewed_at")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(timestamp);

        let mut record = json!({
            "schema_version": "2.0",
            "kind": "panel-qa",
            "subject_id": panel_id,
            "checks": checks,
            "decision": decision,
            "review": {
                "method": method,
                "reviewer": reviewer,
                "reviewed_at": reviewed_at,
            },
            "unresolved_warnings": warnings,
        });
        if !character::identity_issues(&record["checks"][0], &record).is_empty() {
            return Err(Error::invalid("character review is invalid"));
        }

        let existing_bindings = panel_bindings_from_disk(root, panel_id).ok();
        let current_norm_valid = existing_bindings.as_ref().is_some_and(|b| {
            let probe = json!({"subject_id": panel_id, "bindings": b});
            panels::provenance_issues(root, &probe)
                .map(|v| v.is_empty())
                .unwrap_or(false)
                && b["clean_width"].as_u64() == Some(u64::from(width))
                && b["clean_height"].as_u64() == Some(u64::from(height))
        });

        let mut prepared_norm = None;
        if current_norm_valid {
            record["bindings"] = existing_bindings.expect("validated bindings");
        } else {
            let (dest, clean_bytes, norm_doc) = normalization::prepare_in_memory(
                root,
                panel_id,
                &format!("panels/raw/{panel_id}.png"),
                width,
                height,
                "exact",
            )?;
            let norm_bytes = manifest::canonical(&norm_doc);
            let norm_path = format!("panels/{panel_id}/normalization.json");
            record["bindings"] = json!({
                "raw_path": norm_doc["source"]["path"],
                "raw_sha256": norm_doc["source"]["sha256"],
                "raw_width": norm_doc["source"]["size"][0],
                "raw_height": norm_doc["source"]["size"][1],
                "clean_path": dest,
                "clean_sha256": norm_doc["clean"]["sha256"],
                "clean_width": norm_doc["clean"]["size"][0],
                "clean_height": norm_doc["clean"]["size"][1],
                "normalization_path": norm_path,
                "normalization_sha256": bytes_hash(&norm_bytes),
            });
            prepared_norm = Some((dest, clean_bytes, norm_path, norm_bytes));
        }

        if let Some(issue) = panels::record_issue(&record) {
            return Err(Error::invalid(format!(
                "panel review record is invalid: {issue}"
            )));
        }
        if prepared_norm.is_none() && !panels::provenance_issues(root, &record)?.is_empty() {
            return Err(Error::invalid("panel review provenance is invalid"));
        }
        if !character::provenance(root, &record).is_empty() {
            return Err(Error::invalid(
                "panel review character provenance is invalid",
            ));
        }

        let mut changes = Vec::new();
        if let Some((dest, clean_bytes, norm_path, norm_bytes)) = prepared_norm {
            changes.push(Change::Replace(dest, clean_bytes));
            changes.push(Change::Replace(norm_path, norm_bytes));
        }
        changes.push(Change::Replace(
            format!("qa/panels/{panel_id}.json"),
            manifest::canonical(&record),
        ));
        if !warnings.is_empty() {
            let mut project = manifest::read_project(root, false)?;
            append_unique_warnings(&mut project, &warnings)?;
            changes.push(Change::Replace(
                "project.json".into(),
                manifest::canonical(&project),
            ));
        }
        publish(&locked, "studio-panel-review", changes)?;

        if has_failure {
            skill_repair::write_project_plan(&locked, false)?;
            let project = manifest::read_project(root, false)?;
            lifecycle::invalidate(&locked, project, "generation")?;
        } else if all_panels_accepted(root)? {
            let mut project = manifest::read_project(root, false)?;
            if project["status"] == "STORYBOARDED" && crate::resume::stages::references_ready(root)
            {
                project = lifecycle::transition(&locked, project, "REFERENCES_READY", None)?;
            }
            if project["status"] == "REFERENCES_READY" {
                project = lifecycle::transition(&locked, project, "PANELS_READY", None)?;
            }
            if project["status"] == "PANELS_READY" {
                project = lifecycle::transition(&locked, project, "QA_READY", None)?;
            }
            finalize::record_stage(&locked, &project, "generation")?;
        }

        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "decision": decision,
            "record": record,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn pages_prepare(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (locked, leaf) = self.lock_project(storage_name, 300)?;
        let root = locked.root();
        if !all_panels_accepted(root)? {
            return Err(Error::invalid(
                "all current panels require accepted QA before composition",
            ));
        }
        let mut project = manifest::read_project(root, false)?;
        let status = project["status"].as_str().unwrap_or_default().to_owned();
        if !matches!(status.as_str(), "QA_READY" | "LETTERED" | "COMPOSED") {
            return Err(Error::invalid(
                "project is not ready for deterministic page preparation",
            ));
        }
        let plan = lifecycle::plan(root, &manifest::read_project(root, true)?)?;
        let stale: BTreeSet<&str> = items(&plan)
            .iter()
            .filter(|a| {
                a["artifact"] == "stage"
                    && matches!(a["action"].as_str(), Some("regenerate" | "rerun"))
            })
            .filter_map(|a| a["stage"].as_str())
            .collect();
        if stale.contains("lettering") {
            finalize::letter_only(&locked)?;
            finalize::record_stage(&locked, &project, "lettering")?;
        }
        if project["status"] == "QA_READY" {
            project = lifecycle::transition(&locked, project, "LETTERED", None)?;
        }
        if stale.contains("composition") {
            finalize::compose_only(&locked, project.clone())?;
            project = manifest::read_project(root, false)?;
            finalize::record_stage(&locked, &project, "composition")?;
        }
        if project["status"] != "COMPOSED" {
            lifecycle::transition(&locked, project, "COMPOSED", None)?;
        }
        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn review_page_input(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let page_number = params
            .get("page_number")
            .and_then(Value::as_u64)
            .filter(|&v| v >= 1)
            .ok_or_else(|| Error::invalid("page number is invalid"))?
            as usize;
        let (locked, _) = self.lock_project(storage_name, 30)?;
        let root = locked.root();
        require_composed_page(root, page_number)?;
        let mut input = page_quality::page_review_input_locked(root, page_number)?;
        if let Some(staging_output) = params.get("staging_output").and_then(Value::as_str) {
            let page_path = format!("pages/page-{page_number:03}.png");
            let bytes = read_contained_bytes(root, &page_path, MAX_RASTER_BYTES)?;
            self.write_staging_bytes(staging_output, &bytes)?;
            input["staging_output"] = staging_output.into();
        }
        Ok(input)
    }

    fn review_publish_page(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let page_number = params
            .get("page_number")
            .and_then(Value::as_u64)
            .filter(|&v| v >= 1)
            .ok_or_else(|| Error::invalid("page number is invalid"))?
            as usize;
        let checks = params
            .get("checks")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::invalid("visual checks must be an array"))?;
        if params
            .get("character_assessments")
            .is_some_and(|v| !items(v).is_empty())
        {
            return Err(Error::invalid(
                "page review cannot contain panel character assessments",
            ));
        }
        for check in checks {
            if (check["result"] == "warning" || check["severity"] == "warning")
                && let Some(ev) = check["evidence"].as_str()
            {
                validate_warning_text(ev)?;
            }
        }
        let reviewer = params
            .get("reviewer")
            .and_then(Value::as_str)
            .or_else(|| checks.first().and_then(|c| c["reviewer"].as_str()))
            .ok_or_else(|| Error::invalid("reviewer must be non-empty"))?;
        let reviewed_at = params
            .get("reviewed_at")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(timestamp);

        let (locked, leaf) = self.lock_project(storage_name, 60)?;
        let root = locked.root();
        require_composed_page(root, page_number)?;
        let (path, record) = page_quality::publish_page_quality_record_locked(
            &locked,
            page_number,
            checks,
            reviewer,
            &reviewed_at,
        )?;
        let warnings: Vec<String> = items(&record["unresolved_warnings"])
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        if !warnings.is_empty() {
            for w in &warnings {
                validate_warning_text(w)?;
            }
            let mut project = manifest::read_project(root, false)?;
            append_unique_warnings(&mut project, &warnings)?;
            publish(
                &locked,
                "studio-page-review-warnings",
                vec![Change::Replace(
                    "project.json".into(),
                    manifest::canonical(&project),
                )],
            )?;
        }
        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "path": path,
            "record": record,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn review_migrate_page(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let page_number = params
            .get("page_number")
            .and_then(Value::as_u64)
            .filter(|&v| v >= 1)
            .ok_or_else(|| Error::invalid("page number is invalid"))?
            as usize;
        let (locked, leaf) = self.lock_project(storage_name, 30)?;
        let (record, migrated) =
            page_quality::migrate_page_quality_record_locked(&locked, page_number)?;
        let snap = snapshot_from_root(locked.root(), &leaf)?;
        let state = engine_state_digest(locked.root())?;
        Ok(json!({
            "migrated": migrated,
            "record": record,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn project_finalize(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let (locked, leaf) = self.lock_project(storage_name, 300)?;
        let root = locked.root();
        if !all_panels_accepted(root)? {
            return Err(Error::invalid(
                "finalization requires current accepted panel QA",
            ));
        }
        let project = manifest::read_project(root, true)?;
        let page_count = project["settings"]["page_count"]
            .as_u64()
            .filter(|&c| (1..=4).contains(&c))
            .ok_or_else(|| Error::invalid("finalization requires valid settings.page_count"))?
            as usize;
        for page in 1..=page_count {
            let qa_rel = format!("qa/pages/page-{page:03}.json");
            let record = validation::read_value(root, &qa_rel)?
                .ok_or_else(|| Error::invalid("finalization requires current accepted page QA"))?;
            if !validation::page_quality_issues(root, page, &record, None).is_empty()
                || !matches!(
                    record["decision"].as_str(),
                    Some("accept" | "accept-warning")
                )
            {
                return Err(Error::invalid(
                    "finalization requires current accepted page QA",
                ));
            }
        }
        let mut noop = |_: &str, _: &'static str, _: usize, _: usize| {};
        let result = finalize::run_locked(&locked, &mut noop)?;
        let pdf_rel = format!("exports/{leaf}.pdf");
        let pdf_bytes = read_contained_bytes(root, &pdf_rel, MAX_RASTER_BYTES)?;
        if !pdf_bytes.starts_with(b"%PDF-") {
            return Err(Error::export("finalization did not produce a verified PDF"));
        }
        let pdf_sha256 = bytes_hash(&pdf_bytes);
        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "result": result,
            "pdf_relative_path": pdf_rel,
            "pdf_sha256": pdf_sha256,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn project_export(&self, params: &Value) -> Result<Value> {
        let storage_name = req_str(params, "storage_name")?;
        let formats = params
            .get("formats")
            .and_then(Value::as_array)
            .filter(|list| !list.is_empty())
            .ok_or_else(|| Error::invalid("export formats must be unique and non-empty"))?;
        let mut seen = BTreeSet::new();
        let mut requested = Vec::with_capacity(formats.len());
        for fmt in formats {
            let Some(name) = fmt.as_str() else {
                return Err(Error::invalid("unsupported project export format"));
            };
            if !matches!(name, "pdf" | "archive") {
                return Err(Error::invalid("unsupported project export format"));
            }
            if !seen.insert(name) {
                return Err(Error::invalid(
                    "export formats must be unique and non-empty",
                ));
            }
            requested.push(name);
        }
        let export_dir_name = params
            .get("export_dir_name")
            .and_then(Value::as_str)
            .unwrap_or("default");
        validate_safe_segment(export_dir_name, "export_dir_name")?;
        let revision = params.get("revision").and_then(Value::as_u64).unwrap_or(1);

        let (locked, leaf) = self.lock_project(storage_name, 300)?;
        let root = locked.root();
        let mut outputs = serde_json::Map::new();
        if requested.contains(&"pdf") {
            let project = manifest::read_project(root, false)?;
            let pdf_rel = finalize::export_only(&locked, project)?;
            let rel = pdf_rel.as_str().unwrap_or_default();
            let sha = validation::file_hash(root, rel)?.unwrap_or_default();
            outputs.insert(
                "pdf".into(),
                json!({
                    "relative_path": rel,
                    "sha256": sha,
                }),
            );
        }
        if requested.contains(&"archive") {
            let sub = Path::new(export_dir_name);
            if project_fs::metadata(&self.exports, sub)?.is_none() {
                match cap::create_dir(&self.exports, sub, &cap::DirOptions::new()) {
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    res => res?,
                }
            }
            let export_dir = project_fs::open_dir(&self.exports, sub)?;
            let stem = format!("{leaf}-r{revision}");
            let mut filename = format!("{stem}{}", archive::SUFFIX);
            let mut seq = 2u32;
            while project_fs::entry_exists(&export_dir, Path::new(&filename))? {
                filename = format!("{stem}-{seq}{}", archive::SUFFIX);
                seq += 1;
            }
            archive::export_locked_to_dir(root, &leaf, &export_dir, &filename)?;
            let archive_file =
                project_fs::open_file(&export_dir, Path::new(&filename), false, false)?;
            let size = archive_file.metadata()?.len();
            let sha = crate::validation::terminal::sha256(archive_file)?;
            outputs.insert(
                "archive".into(),
                json!({
                    "export_relative_path": format!("{export_dir_name}/{filename}"),
                    "filename": filename,
                    "sha256": sha,
                    "size_bytes": size,
                }),
            );
        }
        let snap = snapshot_from_root(root, &leaf)?;
        let state = engine_state_digest(root)?;
        Ok(json!({
            "outputs": outputs,
            "snapshot": snap,
            "engine_state": state,
        }))
    }

    fn raster_validate(&self, params: &Value) -> Result<Value> {
        let staging_input = req_str(params, "staging_input")?;
        let min_dim = match params.get("min_dimension") {
            None => 1,
            Some(value) => value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or_else(|| Error::invalid("min_dimension must be a positive integer"))?,
        };
        let require_opaque_png = match params.get("require_opaque_png") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| Error::invalid("require_opaque_png must be boolean"))?,
        };
        let bytes = self.read_staging_bytes(staging_input, MAX_RASTER_BYTES)?;
        let sha256 = bytes_hash(&bytes);
        let (decoded, format, _encoded_size, orientation) = raster::normalization_source(&bytes)
            .map_err(|err| match err {
                RasterError::UnsupportedFormat => {
                    Error::image("source image format must be PNG, JPEG, or WEBP")
                }
                RasterError::PixelLimitExceeded => {
                    Error::image("source image exceeds the decoded pixel limit")
                }
                RasterError::Unreadable => Error::image("source is not a readable image"),
            })?;
        let has_alpha = matches!(
            decoded.color(),
            ColorType::La8
                | ColorType::Rgba8
                | ColorType::La16
                | ColorType::Rgba16
                | ColorType::Rgba32F
        );
        let (width, height) = (decoded.width(), decoded.height());
        if require_opaque_png && (format != ImageFormat::Png || has_alpha) {
            return Err(Error::image(
                "raster must be an opaque PNG without transparency",
            ));
        }
        if width < min_dim || height < min_dim {
            return Err(Error::image(format!(
                "raster dimensions must both be at least {min_dim}px"
            )));
        }
        let format_name = match format {
            ImageFormat::Png => "PNG",
            ImageFormat::Jpeg => "JPEG",
            ImageFormat::WebP => "WEBP",
            _ => "UNKNOWN",
        };
        Ok(json!({
            "valid": true,
            "format": format_name,
            "width": width,
            "height": height,
            "exif_orientation": orientation,
            "has_alpha": has_alpha,
            "sha256": sha256,
            "size_bytes": bytes.len(),
        }))
    }

    fn raster_normalize(&self, params: &Value) -> Result<Value> {
        let staging_input = req_str(params, "staging_input")?;
        let staging_output = req_str(params, "staging_output")?;
        let width = params
            .get("width")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .ok_or_else(|| Error::invalid("target width must be a positive integer"))?;
        let height = params
            .get("height")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .ok_or_else(|| Error::invalid("target height must be a positive integer"))?;
        if width > raster::MAX_DIMENSION
            || height > raster::MAX_DIMENSION
            || u64::from(width) * u64::from(height) > MAX_PIXELS
        {
            return Err(Error::invalid(
                "target size exceeds the decoded pixel limit",
            ));
        }
        let mode = params
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("exact");
        if !matches!(mode, "exact" | "fit" | "crop") {
            return Err(Error::invalid(
                "normalization mode must be one of exact, fit, or crop",
            ));
        }
        let bytes = self.read_staging_bytes(staging_input, MAX_RASTER_BYTES)?;
        let (decoded, _format, _encoded_size, _orientation) = raster::normalization_source(&bytes)
            .map_err(|err| match err {
                RasterError::UnsupportedFormat => {
                    Error::image("source image format must be PNG, JPEG, or WEBP")
                }
                RasterError::PixelLimitExceeded => {
                    Error::image("source image exceeds the decoded pixel limit")
                }
                RasterError::Unreadable => Error::image("source is not a readable image"),
            })?;
        let oriented = decoded.into_rgb8();
        let (w, h) = oriented.dimensions();
        let across = u64::from(w) * u64::from(height);
        let down = u64::from(h) * u64::from(width);
        let ratio = |lhs, rhs, div| (u64::from(lhs) * u64::from(rhs) / u64::from(div)) as u32;
        let output_img = match mode {
            "exact" if across != down => {
                return Err(Error::invalid(
                    "exact normalization requires matching aspect ratios",
                ));
            }
            "fit" => {
                let resized = if across >= down {
                    [width, ratio(h, width, w).max(1)]
                } else {
                    [ratio(w, height, h).max(1), height]
                };
                let origin = [(width - resized[0]) / 2, (height - resized[1]) / 2];
                let fit = raster::resize(
                    &oriented,
                    resized[0],
                    resized[1],
                    [0.0, 0.0, w as f32, h as f32],
                );
                let mut canvas = RgbImage::from_pixel(width, height, Rgb([255; 3]));
                imageops::replace(
                    &mut canvas,
                    &fit,
                    i64::from(origin[0]),
                    i64::from(origin[1]),
                );
                canvas
            }
            "crop" => {
                let (cw, ch) = if across > down {
                    (ratio(h, width, height), h)
                } else {
                    (w, ratio(w, height, width))
                };
                if cw == 0 || ch == 0 {
                    return Err(Error::invalid("normalization crop is empty"));
                }
                let (x, y) = ((w - cw) / 2, (h - ch) / 2);
                let cropped = imageops::crop_imm(&oriented, x, y, cw, ch).to_image();
                raster::resize(&cropped, width, height, [0.0, 0.0, cw as f32, ch as f32])
            }
            _ => raster::resize(&oriented, width, height, [0.0, 0.0, w as f32, h as f32]),
        };
        let encoded = raster::png(&output_img)?;
        let sha256 = bytes_hash(&encoded);
        let size_bytes = encoded.len();
        self.write_staging_bytes(staging_output, &encoded)?;
        Ok(json!({
            "staging_output": staging_output,
            "media_type": "image/png",
            "width": width,
            "height": height,
            "sha256": sha256,
            "size_bytes": size_bytes,
        }))
    }
}

/// Serve line-delimited JSON Studio requests over stdin/stdout pinned to `root`.
pub fn serve(root: &Path) -> Result<()> {
    let gateway = StudioGateway::open_inner(root)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let max = contract::MAX_JSON_BYTES;
    let mut frame = Vec::new();
    loop {
        frame.clear();
        if (&mut input)
            .take(max as u64 + 1)
            .read_until(b'\n', &mut frame)?
            == 0
        {
            return Ok(());
        }
        let oversized = frame.len() > max;
        let response = gateway.handle_frame(&frame);
        output.write_all(&manifest::compact(&response))?;
        output.write_all(b"\n")?;
        output.flush()?;
        if oversized {
            return Ok(());
        }
    }
}

fn meta_payload() -> Value {
    let starters: Vec<&str> = init::starter_names().collect();
    json!({
        "protocol_version": PROTOCOL_VERSION,
        "engine_version": env!("COMIC_SOL_VERSION"),
        "project_schema_version": contract::CURRENT_PROJECT_SCHEMA_VERSION,
        "legacy_project_schema_version": contract::LEGACY_PROJECT_SCHEMA_VERSION,
        "page_qa_schema_version": page_quality::CURRENT_PAGE_QA_SCHEMA_VERSION,
        "archive_suffix": archive::SUFFIX,
        "limits": {
            "max_json_bytes": contract::MAX_JSON_BYTES,
            "max_source_bytes": MAX_SOURCE_BYTES,
            "max_encoded_raster_bytes": MAX_RASTER_BYTES,
            "max_decoded_pixels": MAX_PIXELS,
            "max_total_compressed_bytes": MAX_TOTAL_COMPRESSED_BYTES,
            "max_warning_chars": MAX_WARNING_CHARS,
        },
        "panel_check_ids": panels::IDS,
        "page_check_ids": page_quality::PAGE_CHECK_IDS,
        "deterministic_page_check_ids": page_quality::DETERMINISTIC_PAGE_CHECK_IDS,
        "subjective_page_check_ids": page_quality::SUBJECTIVE_PAGE_CHECK_IDS,
        "starter_names": starters,
    })
}

fn error_envelope(id: &Value, error: Error) -> Value {
    let exception = error.exception();
    let raw_detail = error.detail().map(str::to_owned);
    let mut issues = Vec::new();
    if error.code() == "CS-HANDOFF-003"
        && let Some(detail) = &raw_detail
    {
        let stripped = detail
            .strip_prefix("invalid handoff contract: ")
            .unwrap_or(detail);
        for part in stripped.split("; ") {
            if !part.is_empty() {
                issues.push(Value::String(part.to_owned()));
            }
        }
    }
    let payload = error.payload("studio");
    let mut err_obj = payload["error"].clone();
    if let Some(obj) = err_obj.as_object_mut() {
        obj.insert("exception".into(), exception.into());
        if !issues.is_empty() {
            obj.insert("issues".into(), Value::Array(issues));
        }
    }
    json!({
        "id": id,
        "ok": false,
        "data": null,
        "error": err_obj,
    })
}

fn req_str<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid(format!("required parameter: {key}")))
}

fn validate_safe_segment(value: &str, label: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || matches!(value, "." | "..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::invalid(format!("{label} is invalid")));
    }
    Ok(())
}

fn validate_safe_filename(value: &str, label: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 180
        || value.starts_with('.')
        || value.contains("..")
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(Error::invalid(format!("{label} is invalid")));
    }
    Ok(())
}

fn validate_storage_name(storage_name: &str) -> Result<Vec<String>> {
    if storage_name.is_empty() || storage_name.contains('\\') || storage_name.starts_with('/') {
        return Err(Error::invalid("storage_name is invalid"));
    }
    let parts: Vec<&str> = storage_name.split('/').collect();
    if !(1..=2).contains(&parts.len()) {
        return Err(Error::invalid("storage_name must contain 1 or 2 segments"));
    }
    for part in &parts {
        validate_safe_segment(part, "storage_name")?;
    }
    Ok(parts.into_iter().map(str::to_owned).collect())
}

fn scan_no_symlinks(dir: &File, budget: &mut usize, depth: usize) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::limit("the maximum project path depth"));
    }
    let names = project_fs::names_bounded(dir, *budget).map_err(|err| {
        if err.kind() == io::ErrorKind::InvalidData {
            Error::limit("the project entry count limit")
        } else {
            err.into()
        }
    })?;
    *budget -= names.len();
    for name in names {
        let leaf = Path::new(&name);
        let meta = project_fs::metadata(dir, leaf).map_err(|err| {
            if err.code() == "CS-SEC-001" {
                Error::boundary("security-error: project contains a symlink")
            } else {
                err
            }
        })?;
        if meta.is_some_and(|m| m.is_dir()) {
            scan_no_symlinks(&project_fs::open_dir(dir, leaf)?, budget, depth + 1)?;
        }
    }
    Ok(())
}

fn snapshot_from_root(root: &File, leaf: &str) -> Result<Value> {
    let project = manifest::read_project(root, true)?;
    let engine_id = project["project_id"].as_str().unwrap_or_default();
    let status = project["status"].as_str();
    if engine_id != leaf || status.is_none() {
        return Err(Error::invalid("canonical project identity is invalid"));
    }
    Ok(json!({
        "engine_project_id": engine_id,
        "schema_version": project["schema_version"],
        "status": project["status"],
        "title": project["title"],
        "page_count": project["settings"]["page_count"],
        "panel_count": project["settings"]["panel_count"],
        "warnings": project["warnings"],
    }))
}

fn plan_summary(root: &File) -> Result<Value> {
    let mut map = serde_json::Map::new();
    for &(field, rel) in &PLAN_FIELDS {
        let content = match artifact(root, rel)? {
            Some(_) => {
                let bytes = read_contained_bytes(root, rel, contract::MAX_JSON_BYTES as u64)?;
                String::from_utf8(bytes)
                    .map_err(|_| Error::invalid(format!("{rel} is not valid UTF-8")))?
            }
            None => String::new(),
        };
        map.insert(field.into(), Value::String(content));
    }
    Ok(Value::Object(map))
}

fn read_contained_bytes(root: &File, relative: &str, max_bytes: u64) -> Result<Vec<u8>> {
    let (parent, name) =
        artifact(root, relative)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let file = project_fs::open_file(&parent, &name, false, false)?;
    if file.metadata()?.len() > max_bytes {
        return Err(Error::limit(format!(
            "the file size limit of {max_bytes} bytes"
        )));
    }
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(Error::limit(format!(
            "the file size limit of {max_bytes} bytes"
        )));
    }
    Ok(bytes)
}

fn is_excluded_state_path(path: &str) -> bool {
    let lower = caseless::default_case_fold_str(path);
    lower == LOCK_NAME || lower == "logs/transactions" || lower.starts_with("logs/transactions/")
}

fn engine_state_digest(root: &File) -> Result<String> {
    let mut entries: Vec<String> = Vec::new();
    let mut stack = vec![(String::new(), root.try_clone()?)];
    let mut budget = MAX_FILES;
    while let Some((prefix, dir)) = stack.pop() {
        let names = project_fs::names_bounded(&dir, budget).map_err(|err| {
            if err.kind() == io::ErrorKind::InvalidData {
                Error::limit("the project entry count limit")
            } else {
                err.into()
            }
        })?;
        budget -= names.len();
        for name in names {
            let Some(leaf) = name.to_str() else {
                return Err(Error::invalid("non-UTF-8 entry in project"));
            };
            let rel = if prefix.is_empty() {
                leaf.to_owned()
            } else {
                format!("{prefix}/{leaf}")
            };
            if is_excluded_state_path(&rel) {
                continue;
            }
            let meta = project_fs::metadata(&dir, Path::new(leaf))?
                .ok_or_else(|| Error::invalid("project changed during digest"))?;
            if meta.is_dir() {
                if rel.split('/').count() > MAX_DEPTH {
                    return Err(Error::limit("the maximum project path depth"));
                }
                stack.push((rel, project_fs::open_dir(&dir, Path::new(leaf))?));
            } else if meta.is_file() {
                entries.push(rel);
            }
        }
    }
    entries.sort_unstable();
    let mut hasher = Sha256::new();
    for rel in entries {
        let bytes = read_contained_bytes(root, &rel, MAX_RASTER_BYTES)?;
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(&bytes);
        hasher.update(b"\0");
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn panel_bindings_from_disk(root: &File, panel_id: &str) -> Result<Value> {
    let rel = format!("panels/{panel_id}/normalization.json");
    let bytes = read_contained_bytes(root, &rel, contract::MAX_JSON_BYTES as u64)?;
    let text =
        std::str::from_utf8(&bytes).map_err(|_| Error::invalid("normalization not UTF-8"))?;
    let norm = manifest::parse_document(text, &rel)?;
    let source = &norm["source"];
    let clean = &norm["clean"];
    Ok(json!({
        "raw_path": source["path"],
        "raw_sha256": source["sha256"],
        "raw_width": source["size"][0],
        "raw_height": source["size"][1],
        "clean_path": clean["path"],
        "clean_sha256": clean["sha256"],
        "clean_width": clean["size"][0],
        "clean_height": clean["size"][1],
        "normalization_path": rel,
        "normalization_sha256": bytes_hash(&bytes),
    }))
}

fn all_panels_accepted(root: &File) -> Result<bool> {
    let Some(board) = validation::read_value(root, "plan/storyboard.json")? else {
        return Ok(false);
    };
    let panel_ids: Vec<&str> = items(&board["pages"])
        .iter()
        .flat_map(|page| items(&page["panels"]))
        .filter_map(|p| p["id"].as_str())
        .collect();
    if panel_ids.is_empty() {
        return Ok(false);
    }
    for id in panel_ids {
        let Some(record) = validation::read_value(root, &format!("qa/panels/{id}.json"))? else {
            return Ok(false);
        };
        if !matches!(
            record["decision"].as_str(),
            Some("accept" | "accept-warning")
        ) || !panels::reusable(root, &record, id)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn require_composed_page(root: &File, page_number: usize) -> Result<()> {
    let board = validation::read_value(root, "plan/storyboard.json")?
        .ok_or_else(|| Error::invalid("storyboard is missing"))?;
    let exists = items(&board["pages"])
        .iter()
        .any(|p| validation::number_equal(&p["number"], page_number));
    if !exists {
        return Err(Error::invalid("page is absent from the current storyboard"));
    }
    let project = manifest::read_project(root, true)?;
    let status = project["status"].as_str().unwrap_or_default();
    if !matches!(
        status,
        "COMPOSED" | "EXPORTED" | "COMPLETE" | "COMPLETE_WITH_WARNINGS"
    ) || !all_panels_accepted(root)?
    {
        return Err(Error::invalid(
            "page review requires current composed pages and accepted panels",
        ));
    }
    Ok(())
}

fn validate_warning_text(text: &str) -> Result<()> {
    if text.trim().is_empty() || text.chars().count() > MAX_WARNING_CHARS {
        return Err(Error::invalid(format!(
            "warning must be a non-empty string of at most {MAX_WARNING_CHARS} characters"
        )));
    }
    if validation::has_secret(text) {
        return Err(Error::invalid(
            "narrative field must not contain secrets or credentials",
        ));
    }
    Ok(())
}

fn append_unique_warnings(project: &mut Value, warnings: &[String]) -> Result<()> {
    let list = project["warnings"]
        .as_array_mut()
        .ok_or_else(|| Error::invalid("manifest warnings must be an array"))?;
    for w in warnings {
        if !list
            .iter()
            .any(|existing| existing.as_str() == Some(w.as_str()))
        {
            list.push(Value::String(w.clone()));
        }
    }
    Ok(())
}
