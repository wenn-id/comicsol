use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{VERSION as REPORT_SCHEMA_VERSION, validate};
use crate::error::{Error, Result, contract};
use crate::validation::bytes_hash;
use crate::{init, manifest, project_fs};

const SUMMARY_KIND: &str = "comic-sol-dogfood-summary";
const SUMMARY_SCHEMA_VERSION: &str = "1.0";
const MAX_REPORT_INPUTS: usize = 1000;
const MIN_TARGET_REPORTS: usize = 20;
const MAX_TARGET_REPORTS: usize = 50;
const MIN_TARGET_ALIASES: usize = 10;

const COLLECTION_LIMITATIONS: &[&str] = &[
    "Aggregates only valid, explicitly consented comic-sol-dogfood-report schema 1.0 files supplied locally; no report is uploaded.",
    "Observed cohort aliases are anonymous labels, not verified external creator identities.",
    "Selection, recruitment, self-reporting, and missing-data bias are not corrected by this deterministic aggregate.",
    "Dogfood evidence does not prove adoption or visual quality and is never combined with deterministic benchmark results.",
];

fn round6(value: f64) -> f64 {
    (value * 1_000_000.0).round_ties_even() / 1_000_000.0
}

fn rate(numerator: u64, denominator: u64, missing: u64) -> Result<Value> {
    if numerator > denominator {
        return Err(Error::dogfood("aggregate rate counts are inconsistent"));
    }
    let value = if denominator == 0 {
        Value::Null
    } else {
        json!(round6(numerator as f64 / denominator as f64))
    };
    Ok(json!({
        "numerator": numerator,
        "denominator": denominator,
        "missing": missing,
        "value": value,
    }))
}

fn ratio(numerator: u64, denominator: u64, missing: u64) -> Value {
    let value = if denominator == 0 {
        Value::Null
    } else {
        json!(round6(numerator as f64 / denominator as f64))
    };
    json!({
        "numerator": numerator,
        "denominator": denominator,
        "missing": missing,
        "value": value,
    })
}

fn duration(values: &mut [u64], sample_size: usize) -> Value {
    let observed = values.len();
    let median = if values.is_empty() {
        Value::Null
    } else {
        values.sort_unstable();
        let mid = observed / 2;
        if observed % 2 == 1 {
            json!(values[mid])
        } else {
            let sum = values[mid - 1] + values[mid];
            json!(sum as f64 / 2.0)
        }
    };
    json!({
        "observed": observed,
        "missing": sample_size - observed,
        "median_minutes": median,
    })
}

fn load_reports(paths: &[PathBuf]) -> Result<Vec<(String, Value)>> {
    if paths.is_empty() {
        return Err(Error::dogfood("at least one dogfood report is required"));
    }
    if paths.len() > MAX_REPORT_INPUTS {
        return Err(Error::dogfood(format!(
            "report input count exceeds MAX_REPORT_INPUTS={MAX_REPORT_INPUTS}"
        )));
    }
    let mut loaded = Vec::with_capacity(paths.len());
    let mut seen = BTreeSet::new();
    for path in paths {
        let expanded = init::expand(path);
        let bytes = init::read_file(&expanded, contract::MAX_JSON_BYTES)
            .map_err(|_| Error::dogfood("report input is invalid: dogfood report is unreadable"))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| Error::dogfood("report input is invalid: dogfood report must be UTF-8"))?;
        let report = manifest::parse_document(text, "dogfood report")
            .map_err(|_| Error::dogfood("report input is invalid: invalid JSON"))?;
        validate(&report, true)?;
        let digest = bytes_hash(&manifest::canonical(&report));
        if !seen.insert(digest.clone()) {
            return Err(Error::dogfood("duplicate canonical dogfood report input"));
        }
        loaded.push((digest, report));
    }
    loaded.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(loaded)
}

fn collection_window(count: usize) -> &'static str {
    if count < MIN_TARGET_REPORTS {
        "below-target-window"
    } else if count <= MAX_TARGET_REPORTS {
        "target-window"
    } else {
        "beyond-target-window"
    }
}

fn gate_status(count: usize, aliases: usize) -> &'static str {
    if count < MIN_TARGET_REPORTS || aliases < MIN_TARGET_ALIASES {
        "insufficient-evidence"
    } else if count <= MAX_TARGET_REPORTS {
        "target-window"
    } else {
        "beyond-target-window"
    }
}

pub(crate) fn aggregate(paths: &[PathBuf]) -> Result<Value> {
    let loaded = load_reports(paths)?;
    let sample_size = loaded.len();

    let mut completion_count = 0u64;
    let mut verified_pdf_count = 0u64;
    let mut blocked_count = 0u64;
    let mut blocked_categories: BTreeMap<String, u64> = BTreeMap::new();
    let mut committed_resumes = 0u64;
    let mut failed_resume_total = 0u64;
    let mut failed_resume_observed = 0usize;
    let mut retry_numerator = 0u64;
    let mut retry_denominator = 0u64;
    let mut panel_count = 0u64;
    let mut handoff_reports = 0u64;
    let mut handoff_count = 0u64;
    let mut handoff_completions = 0u64;
    let mut manual_interventions = 0u64;
    let mut would_use_again = 0u64;
    let mut friction_categories: BTreeMap<String, u64> = BTreeMap::new();
    let mut setup_minutes = Vec::with_capacity(sample_size);
    let mut first_project_minutes = Vec::with_capacity(sample_size);
    let mut pdf_minutes = Vec::with_capacity(sample_size);
    let mut aliases = BTreeSet::new();
    let mut missing_aliases = 0usize;

    for (_, report) in &loaded {
        let derived = &report["derived"];
        let creator = &report["creator"];
        if matches!(
            derived["terminal_status"].as_str(),
            Some("COMPLETE" | "COMPLETE_WITH_WARNINGS")
        ) {
            completion_count += 1;
        }
        if derived["final_pdf_verified"] == true {
            verified_pdf_count += 1;
        }
        if let Some(items) = derived["blocked_categories"].as_array() {
            if !items.is_empty() {
                blocked_count += 1;
            }
            for item in items {
                if let Some(cat) = item.as_str() {
                    *blocked_categories.entry(cat.to_owned()).or_insert(0) += 1;
                }
            }
        }
        committed_resumes += derived["successful_resumes"].as_u64().unwrap_or(0);
        if let Some(failed) = creator["failed_resume_attempts"].as_u64() {
            failed_resume_total += failed;
            failed_resume_observed += 1;
        }
        retry_numerator += derived["generation_attempts"]["retries"]
            .as_u64()
            .unwrap_or(0);
        retry_denominator += derived["generation_attempts"]["total"]
            .as_u64()
            .unwrap_or(0);
        panel_count += derived["panel_count"].as_u64().unwrap_or(0);
        let h = derived["handoff_count"].as_u64().unwrap_or(0);
        if h > 0 {
            handoff_reports += 1;
        }
        handoff_count += h;
        handoff_completions += derived["handoff_completions"].as_u64().unwrap_or(0);
        if creator["manual_intervention"] == true {
            manual_interventions += 1;
        }
        if creator["would_use_again"] == true {
            would_use_again += 1;
        }
        if let Some(items) = creator["friction_categories"].as_array() {
            for item in items {
                if let Some(cat) = item.as_str() {
                    *friction_categories.entry(cat.to_owned()).or_insert(0) += 1;
                }
            }
        }
        setup_minutes.push(creator["setup_minutes"].as_u64().unwrap_or(0));
        first_project_minutes.push(creator["first_project_minutes"].as_u64().unwrap_or(0));
        pdf_minutes.push(creator["pdf_minutes"].as_u64().unwrap_or(0));
        match &creator["cohort_alias"] {
            Value::Null => missing_aliases += 1,
            Value::String(alias) if !alias.is_empty() => {
                aliases.insert(alias.clone());
            }
            _ => return Err(Error::dogfood("validated report cohort_alias is invalid")),
        }
    }

    let alias_count = aliases.len();
    let resume_missing = (sample_size - failed_resume_observed) as u64;
    let n = sample_size as u64;

    Ok(json!({
        "evidence_planes": {
            "deterministic_mechanics": {
                "included": false,
                "label": "deterministic mechanics",
                "statement": "Separate deterministic benchmark evidence; never combined with this dogfood aggregate.",
            },
            "opt_in_creator_adoption_evidence": {
                "included": true,
                "label": "opt-in creator adoption evidence",
                "statement": "Valid consented local reports are aggregated here; deterministic fixtures do not prove adoption.",
            },
            "retained_live_visual_evidence": {
                "included": false,
                "label": "retained live visual evidence",
                "statement": "Separate retained-render evidence; no visual-quality claim is derived from these reports.",
            },
        },
        "kind": SUMMARY_KIND,
        "limitations": COLLECTION_LIMITATIONS,
        "metrics": {
            "blocked_category_counts": blocked_categories,
            "blocked_rate": rate(blocked_count, n, 0)?,
            "completion_rate": rate(completion_count, n, 0)?,
            "durations": {
                "first_project": duration(&mut first_project_minutes, sample_size),
                "setup": duration(&mut setup_minutes, sample_size),
                "verified_pdf": duration(&mut pdf_minutes, sample_size),
            },
            "friction_category_counts": friction_categories,
            "handoff_completion_rate": rate(handoff_completions, handoff_count, 0)?,
            "handoff_use_rate": rate(handoff_reports, n, 0)?,
            "manual_filesystem_intervention_rate": rate(manual_interventions, n, 0)?,
            "resume_outcomes": {
                "committed_successful_resumes": committed_resumes,
                "self_reported_failed_resume_attempts": {
                    "missing_reports": resume_missing,
                    "observed_reports": failed_resume_observed,
                    "total": failed_resume_total,
                },
                "success_rate": rate(committed_resumes, committed_resumes + failed_resume_total, resume_missing)?,
            },
            "retries_per_panel": ratio(retry_numerator, panel_count, 0),
            "retry_rate": rate(retry_numerator, retry_denominator, 0)?,
            "verified_pdf_rate": rate(verified_pdf_count, n, 0)?,
            "would_use_again_rate": rate(would_use_again, n, 0)?,
        },
        "report_schema_version": REPORT_SCHEMA_VERSION,
        "sample": {
            "collection_window": collection_window(sample_size),
            "gate_status": gate_status(sample_size, alias_count),
            "missing_cohort_aliases": missing_aliases,
            "observed_cohort_aliases": alias_count,
            "reports": sample_size,
            "target": {
                "maximum_reports": MAX_TARGET_REPORTS,
                "minimum_observed_cohort_aliases": MIN_TARGET_ALIASES,
                "minimum_reports": MIN_TARGET_REPORTS,
            },
            "verification_responsibility": "Observed aliases are anonymous cohort labels; external creator identity verification remains a maintainer responsibility.",
        },
        "schema_version": SUMMARY_SCHEMA_VERSION,
    }))
}

fn display(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

pub(crate) fn render_markdown(summary: &Value) -> Result<String> {
    if summary["kind"] != SUMMARY_KIND || summary["schema_version"] != SUMMARY_SCHEMA_VERSION {
        return Err(Error::dogfood("dogfood summary kind/schema is invalid"));
    }
    let sample = &summary["sample"];
    let metrics = &summary["metrics"];
    let planes = &summary["evidence_planes"];
    let mut lines = vec![
        "# Comic Sol dogfood summary".to_owned(),
        String::new(),
        "## Evidence planes".to_owned(),
        String::new(),
    ];
    for key in [
        "deterministic_mechanics",
        "retained_live_visual_evidence",
        "opt_in_creator_adoption_evidence",
    ] {
        let plane = &planes[key];
        let label = capitalize(plane["label"].as_str().unwrap_or(key));
        let stmt = plane["statement"].as_str().unwrap_or_default();
        lines.push(format!("- **{label}:** {stmt}"));
    }
    let target = &sample["target"];
    lines.extend([
        String::new(),
        "## Sample and collection limitations".to_owned(),
        String::new(),
        format!("- Valid consented reports: **{}**", display(&sample["reports"])),
        format!(
            "- Observed anonymous cohort aliases: **{}**",
            display(&sample["observed_cohort_aliases"])
        ),
        format!(
            "- Reports with no cohort alias: **{}**",
            display(&sample["missing_cohort_aliases"])
        ),
        format!("- Gate status: `{}`", display(&sample["gate_status"])),
        format!(
            "- Collection window: `{}`",
            display(&sample["collection_window"])
        ),
        format!(
            "- Target: at least {} distinct observed aliases and {}–{} reports.",
            display(&target["minimum_observed_cohort_aliases"]),
            display(&target["minimum_reports"]),
            display(&target["maximum_reports"]),
        ),
        "- Observed aliases do not verify external creator identity; verification remains a maintainer responsibility.".to_owned(),
        String::new(),
        "## Rates".to_owned(),
        String::new(),
        "| Metric | Numerator | Denominator | Missing | Value |".to_owned(),
        "| --- | ---: | ---: | ---: | ---: |".to_owned(),
    ]);
    let rate_rows = [
        ("Completion", &metrics["completion_rate"]),
        ("Verified PDF", &metrics["verified_pdf_rate"]),
        ("Blocked", &metrics["blocked_rate"]),
        (
            "Resume success (committed / committed + self-reported failed)",
            &metrics["resume_outcomes"]["success_rate"],
        ),
        ("Retry attempts", &metrics["retry_rate"]),
        ("Retries per panel", &metrics["retries_per_panel"]),
        ("Handoff use", &metrics["handoff_use_rate"]),
        ("Handoff completion", &metrics["handoff_completion_rate"]),
        (
            "Manual filesystem intervention",
            &metrics["manual_filesystem_intervention_rate"],
        ),
        ("Would use again", &metrics["would_use_again_rate"]),
    ];
    for (label, r) in rate_rows {
        lines.push(format!(
            "| {label} | {} | {} | {} | {} |",
            display(&r["numerator"]),
            display(&r["denominator"]),
            display(&r["missing"]),
            display(&r["value"]),
        ));
    }
    let outcomes = &metrics["resume_outcomes"];
    let failed = &outcomes["self_reported_failed_resume_attempts"];
    lines.extend([
        String::new(),
        "## Resume evidence".to_owned(),
        String::new(),
        format!(
            "- Committed successful resumes (engine-derived): **{}**",
            display(&outcomes["committed_successful_resumes"])
        ),
        format!(
            "- Self-reported failed resume attempts: **{}** across **{}** observed reports; **{}** reports missing.",
            display(&failed["total"]),
            display(&failed["observed_reports"]),
            display(&failed["missing_reports"]),
        ),
        String::new(),
        "## Categories".to_owned(),
        String::new(),
        "### Blocked categories".to_owned(),
        String::new(),
    ]);
    if let Some(obj) = metrics["blocked_category_counts"].as_object()
        && !obj.is_empty()
    {
        for (name, count) in obj {
            lines.push(format!("- `{name}`: {}", display(count)));
        }
    } else {
        lines.push("- None observed.".to_owned());
    }
    lines.extend([
        String::new(),
        "### Friction categories".to_owned(),
        String::new(),
    ]);
    if let Some(obj) = metrics["friction_category_counts"].as_object()
        && !obj.is_empty()
    {
        for (name, count) in obj {
            lines.push(format!("- `{name}`: {}", display(count)));
        }
    } else {
        lines.push("- None observed.".to_owned());
    }
    let durations = &metrics["durations"];
    lines.extend([
        String::new(),
        "## Durations".to_owned(),
        String::new(),
        "| Duration | Observed | Missing | Median minutes |".to_owned(),
        "| --- | ---: | ---: | ---: |".to_owned(),
    ]);
    for (label, key) in [
        ("Setup", "setup"),
        ("First project", "first_project"),
        ("Verified PDF", "verified_pdf"),
    ] {
        let d = &durations[key];
        lines.push(format!(
            "| {label} | {} | {} | {} |",
            display(&d["observed"]),
            display(&d["missing"]),
            display(&d["median_minutes"]),
        ));
    }
    lines.extend([String::new(), "## Limitations".to_owned(), String::new()]);
    if let Some(items) = summary["limitations"].as_array() {
        for lim in items {
            lines.push(format!("- {}", display(lim)));
        }
    }
    Ok(lines.join("\n") + "\n")
}

fn read_existing_external(path: &Path) -> Result<Option<Vec<u8>>> {
    let (parent, leaf) = project_fs::external_target_absolute(path, None, false)
        .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))?;
    let leaf = Path::new(&leaf);
    match project_fs::metadata(&parent, leaf) {
        Ok(Some(meta)) if meta.is_file() => {
            let bytes = init::read_file(path, contract::MAX_JSON_BYTES)
                .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))?;
            Ok(Some(bytes))
        }
        Ok(Some(_)) => Err(Error::dogfood(
            "dogfood summary output cannot be written safely",
        )),
        Ok(None) => Ok(None),
        Err(_) => Err(Error::dogfood(
            "dogfood summary output cannot be written safely",
        )),
    }
}

pub(crate) fn write_summary(
    report_paths: &[PathBuf],
    json_output: &Path,
    markdown_output: &Path,
) -> Result<Value> {
    let json_path = std::path::absolute(init::expand(json_output))
        .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))?;
    let md_path = std::path::absolute(init::expand(markdown_output))
        .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))?;
    let norm = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if norm(&json_path) == norm(&md_path) {
        return Err(Error::dogfood(
            "JSON and Markdown outputs must be different files",
        ));
    }
    let summary = aggregate(report_paths)?;
    let json_bytes = manifest::canonical(&summary);
    let md_bytes = render_markdown(&summary)?.into_bytes();

    if let Some(parent) = json_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))?;
    }
    if let Some(parent) = md_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))?;
    }
    let orig_json = read_existing_external(&json_path)?;
    let orig_md = read_existing_external(&md_path)?;

    let write_pair = |path: &Path, data: &[u8]| -> Result<()> {
        let (parent, leaf) = project_fs::external_target_absolute(path, None, false)
            .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))?;
        project_fs::atomic_write(&parent, Path::new(&leaf), data)
            .map_err(|_| Error::dogfood("dogfood summary output cannot be written safely"))
    };
    let restore = |path: &Path, orig: Option<Vec<u8>>| {
        if let Ok((parent, leaf)) = project_fs::external_target_absolute(path, None, false) {
            let leaf = Path::new(&leaf);
            if let Some(data) = orig {
                let _ = project_fs::atomic_write(&parent, leaf, &data);
            } else {
                let _ = project_fs::remove_file(&parent, leaf);
                let _ = project_fs::sync_directory(&parent);
            }
        }
    };

    if let Err(err) = write_pair(&json_path, &json_bytes) {
        restore(&json_path, orig_json);
        return Err(err);
    }
    if let Err(err) = write_pair(&md_path, &md_bytes) {
        restore(&md_path, orig_md);
        restore(&json_path, orig_json);
        return Err(err);
    }
    Ok(summary)
}
