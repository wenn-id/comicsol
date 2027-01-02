use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};

use crate::error::{Error, Result, contract};
use crate::project_fs;

use contract::{
    MAX_JOURNAL_BYTES, MAX_JOURNAL_ENTRIES, MAX_JOURNAL_STRING_CHARS, MAX_JSON_BYTES as MAX_BYTES,
    MAX_JSON_DEPTH as MAX_DEPTH, MAX_JSON_ENTRIES as MAX_ENTRIES,
    MAX_JSON_STRING_CHARS as MAX_STRING_CHARS,
};

#[derive(Clone, Copy)]
struct Limits {
    bytes: usize,
    entries: usize,
    string_chars: usize,
}

const GENERIC_LIMITS: Limits = Limits {
    bytes: MAX_BYTES,
    entries: MAX_ENTRIES,
    string_chars: MAX_STRING_CHARS,
};

// Transaction journals inline base64 append tails/payloads, so they carry
// their own documented caps, generated from the canonical Python writer.
const JOURNAL_LIMITS: Limits = Limits {
    bytes: MAX_JOURNAL_BYTES,
    entries: MAX_JOURNAL_ENTRIES,
    string_chars: MAX_JOURNAL_STRING_CHARS,
};

pub fn read(dir: &File, name: &str) -> Result<Value> {
    read_document(dir, Path::new(name), name)
        .map(|(value, _)| value)
        .map_err(|error| {
            if error
                .detail()
                .is_some_and(|detail| detail.starts_with("JSONDecodeError:"))
            {
                Error::invalid("JSONDecodeError")
            } else {
                error
            }
        })
}

pub fn read_document(dir: &File, name_path: &Path, label: &str) -> Result<(Value, String)> {
    read_document_with_limits(dir, name_path, label, GENERIC_LIMITS)
}

/// Read a transaction journal under the journal-specific caps, matching
/// the Python recovery reader.
pub fn read_journal(dir: &File) -> Result<Value> {
    read_document_with_limits(
        dir,
        Path::new("journal.json"),
        "journal.json",
        JOURNAL_LIMITS,
    )
    .map(|(value, _)| value)
}

fn read_document_with_limits(
    dir: &File,
    name_path: &Path,
    label: &str,
    limits: Limits,
) -> Result<(Value, String)> {
    let _ = project_fs::metadata(dir, name_path)?;
    let file = project_fs::open_file(dir, name_path, false, false)?;
    let size_limit = || Error::limit(format!("the file size limit of {} bytes", limits.bytes));
    if file.metadata()?.len() > limits.bytes as u64 {
        return Err(size_limit());
    }
    let mut bytes = Vec::new();
    file.take(limits.bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limits.bytes {
        return Err(size_limit());
    }
    let text = String::from_utf8(bytes).map_err(|_| Error::invalid("UnicodeDecodeError"))?;
    let value = parse_document_with_limits(&text, label, limits)?;
    Ok((value, text))
}

pub fn parse_document(text: &str, label: &str) -> Result<Value> {
    parse_document_with_limits(text, label, GENERIC_LIMITS)
}

/// Validate a journal document the writer is about to publish, under the
/// same caps recovery will read it with.
pub fn parse_journal_document(text: &str) -> Result<Value> {
    parse_document_with_limits(text, "journal.json", JOURNAL_LIMITS)
}

fn parse_document_with_limits(text: &str, label: &str, limits: Limits) -> Result<Value> {
    if text.len() > limits.bytes {
        return Err(Error::limit(format!(
            "the file size limit of {} bytes",
            limits.bytes
        )));
    }
    check_structure(text, label, limits.entries)?;
    let value: Value = serde_json::from_str(text)
        .map_err(|error| Error::invalid(json_decode_detail(text, error)))?;
    let mut pending = vec![&value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Object(fields) => {
                if fields
                    .keys()
                    .any(|key| key.chars().count() > limits.string_chars)
                {
                    return Err(Error::limit(format!(
                        "the JSON string length limit of {} characters",
                        limits.string_chars
                    )));
                }
                pending.extend(fields.values());
            }
            Value::Array(items) => pending.extend(items),
            Value::String(text) if text.chars().count() > limits.string_chars => {
                return Err(Error::limit(format!(
                    "the JSON string length limit of {} characters",
                    limits.string_chars
                )));
            }
            Value::Number(number) if number.to_string().len() > limits.string_chars => {
                return Err(Error::limit(format!(
                    "the JSON string length limit of {} characters",
                    limits.string_chars
                )));
            }
            _ => {}
        }
    }
    Ok(value)
}

fn json_decode_detail(text: &str, error: serde_json::Error) -> String {
    let suffix = format!(" at line {} column {}", error.line(), error.column());
    let error_text = error.to_string();
    let cause = error_text.strip_suffix(&suffix).unwrap_or(&error_text);
    let preceding = text
        .split_inclusive('\n')
        .take(error.line().saturating_sub(1))
        .map(str::len)
        .sum::<usize>();
    let position = if error.is_eof() {
        text.len()
    } else {
        (preceding + error.column().saturating_sub(1)).min(text.len())
    };
    let position = text.floor_char_boundary(position);
    let prior = text[..position].trim_end();
    let message = match cause {
        "expected value" | "expected ident" | "invalid number" | "EOF while parsing a value" => {
            "Expecting value"
        }
        "key must be a string" => "Expecting property name enclosed in double quotes",
        "EOF while parsing an object" if prior.ends_with(['{', ',']) => {
            "Expecting property name enclosed in double quotes"
        }
        "expected `:`" => "Expecting ':' delimiter",
        "expected `,` or `}`"
        | "expected `,` or `]`"
        | "EOF while parsing an object"
        | "EOF while parsing a list" => "Expecting ',' delimiter",
        "trailing characters" => "Extra data",
        "trailing comma" if text[position..].starts_with('}') => {
            "Expecting property name enclosed in double quotes"
        }
        "trailing comma" => "Expecting value",
        _ => return format!("JSONDecodeError: {cause}{suffix}"),
    };
    let line = text[..position]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
        + 1;
    let column = text[..position]
        .rsplit('\n')
        .next()
        .unwrap_or("")
        .chars()
        .count()
        + 1;
    let index = text[..position].chars().count();
    format!("JSONDecodeError: {message}: line {line} column {column} (char {index})")
}

fn check_structure(text: &str, name: &str, max_entries: usize) -> Result<()> {
    let mut commas = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
            continue;
        }
        match byte {
            b'"' => quoted = true,
            b'{' | b'[' => {
                if commas.len() == MAX_DEPTH {
                    return Err(Error::limit(format!(
                        "the JSON nesting depth limit of {MAX_DEPTH} for {name}"
                    )));
                }
                commas.push(0);
            }
            b'}' | b']' => {
                commas.pop();
            }
            b',' => {
                if let Some(count) = commas.last_mut() {
                    *count += 1;
                    if *count >= max_entries {
                        return Err(Error::limit(format!(
                            "the JSON collection size limit of {max_entries} entries"
                        )));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn read_project(root: &File, normalize_legacy: bool) -> Result<Value> {
    let mut value = if normalize_legacy {
        read(root, "project.json")?
    } else {
        read_document(root, Path::new("project.json"), "project.json")
            .map_err(|error| {
                match error
                    .detail()
                    .and_then(|detail| detail.strip_prefix("JSONDecodeError: "))
                {
                    Some(detail) if !detail.contains(['/', '\\']) => Error::invalid(detail),
                    Some(_) => Error::invalid("JSONDecodeError"),
                    None => error,
                }
            })?
            .0
    };
    let manifest = value
        .as_object_mut()
        .ok_or_else(|| Error::invalid("expected a JSON object: <path>"))?;
    if let Some(version) = manifest.get("schema_version") {
        if !supported_version(version) {
            return Err(unsupported_version(version));
        }
    } else if normalize_legacy {
        manifest.insert(
            "schema_version".into(),
            contract::LEGACY_PROJECT_SCHEMA_VERSION.into(),
        );
    }
    Ok(value)
}

pub fn supported_version(version: &Value) -> bool {
    matches!(
        version.as_str(),
        Some(contract::CURRENT_PROJECT_SCHEMA_VERSION | contract::LEGACY_PROJECT_SCHEMA_VERSION)
    )
}

pub(crate) fn migrate_project_in_memory(manifest: &Value) -> Result<Value> {
    let mut source = manifest.clone();
    let Some(object) = source.as_object_mut() else {
        return Err(Error::invalid("project.json must contain a JSON object"));
    };
    let version = object
        .get("schema_version")
        .cloned()
        .unwrap_or_else(|| contract::LEGACY_PROJECT_SCHEMA_VERSION.into());
    if version == contract::CURRENT_PROJECT_SCHEMA_VERSION {
        object.insert(
            "schema_version".into(),
            contract::CURRENT_PROJECT_SCHEMA_VERSION.into(),
        );
        return Ok(source);
    }
    if version != contract::LEGACY_PROJECT_SCHEMA_VERSION {
        return Err(unsupported_version(&version));
    }
    if object.contains_key("handoff") {
        return Err(Error::invalid(
            "project schema 1.0 must not contain a handoff object",
        ));
    }
    object.insert(
        "handoff".into(),
        serde_json::json!({
            "contract_version": "1.0",
            "locked_scope_sha256": null,
            "manifest_path": null,
        }),
    );
    object.insert(
        "schema_version".into(),
        contract::CURRENT_PROJECT_SCHEMA_VERSION.into(),
    );
    crate::validation::bound_manifest(&source)?;
    Ok(source)
}

pub(crate) fn migrate_project_locked(
    locked: &crate::project_fs::LockedProject,
) -> Result<(Value, bool)> {
    let current = read_project(locked.root(), false)?;
    if current.get("schema_version").and_then(Value::as_str)
        == Some(contract::CURRENT_PROJECT_SCHEMA_VERSION)
    {
        return Ok((current, false));
    }
    let migrated = migrate_project_in_memory(&current)?;
    crate::recovery::publish(
        locked,
        "schema-migration",
        vec![crate::recovery::Change::Replace(
            "project.json".into(),
            canonical(&migrated),
        )],
    )?;
    Ok((migrated, true))
}

fn unsupported_version(version: &Value) -> Error {
    let detail = match version {
        Value::String(version) if version.contains(['/', '\\']) => {
            "UnsupportedSchemaVersionError".to_owned()
        }
        Value::String(version) => {
            let reason = match version_parts(version) {
                None => "invalid version format; expected major.minor".to_owned(),
                Some(parts)
                    if parts
                        > version_parts(contract::CURRENT_PROJECT_SCHEMA_VERSION)
                            .expect("valid project schema version") =>
                {
                    format!(
                        "reader supports up to {}; upgrade Comic Sol before opening this project",
                        contract::CURRENT_PROJECT_SCHEMA_VERSION
                    )
                }
                Some(_) => format!(
                    "reader requires at least {}; no migration path is registered",
                    contract::LEGACY_PROJECT_SCHEMA_VERSION
                ),
            };
            let version: String = version
                .chars()
                .flat_map(|ch| {
                    match ch {
                        '\n' => "\\n".into(),
                        '\r' => "\\r".into(),
                        '\t' => "\\t".into(),
                        ch if ch.is_control() => format!("\\x{:02x}", u32::from(ch)),
                        ch => ch.to_string(),
                    }
                    .chars()
                    .collect::<Vec<_>>()
                })
                .collect();
            format!("project schema {version} is unsupported: {reason}")
        }
        other => {
            let description = match other {
                Value::Null => "None".into(),
                Value::Bool(true) => "True".into(),
                Value::Bool(false) => "False".into(),
                Value::Number(number) => number.to_string(),
                _ => return Error::invalid("UnsupportedSchemaVersionError"),
            };
            format!(
                "project schema {description} is unsupported: schema version must be a string in major.minor format"
            )
        }
    };
    Error::invalid(detail)
}

type VersionPart<'a> = (usize, &'a str);
fn version_parts(version: &str) -> Option<(VersionPart<'_>, VersionPart<'_>)> {
    let (major, minor) = version.split_once('.')?;
    let digits = |part: &str| {
        !part.is_empty()
            && (part == "0" || !part.starts_with('0'))
            && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    (digits(major) && digits(minor)).then_some(((major.len(), major), (minor.len(), minor)))
}

struct StatusJson;

struct CompactJson;

struct CanonicalJson(PrettyFormatter<'static>);

impl Formatter for StatusJson {
    fn begin_array_value<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if !first {
            writer.write_all(b", ")?;
        }
        Ok(())
    }

    fn begin_object_key<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        self.begin_array_value(writer, first)
    }

    fn begin_object_value<W: Write + ?Sized>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }

    fn write_number_str<W: Write + ?Sized>(
        &mut self,
        writer: &mut W,
        text: &str,
    ) -> io::Result<()> {
        if !text.contains(['.', 'e', 'E']) {
            return writer.write_all(if text == "-0" { b"0" } else { text.as_bytes() });
        }
        let value: f64 = text.parse().map_err(io::Error::other)?;
        if value.is_infinite() {
            let infinity = if value.is_sign_negative() {
                "-Infinity"
            } else {
                "Infinity"
            };
            return writer.write_all(infinity.as_bytes());
        }
        self.write_f64(writer, value)
    }

    fn write_f64<W: Write + ?Sized>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        let number = format!("{value:?}");
        if let Some((significand, exponent)) = number.split_once('e') {
            let exponent: i32 = exponent.parse().map_err(io::Error::other)?;
            return write!(writer, "{significand}e{exponent:+03}");
        }
        writer.write_all(number.as_bytes())
    }
}

impl Formatter for CanonicalJson {
    fn begin_array<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_array(w)
    }
    fn end_array<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array(w)
    }
    fn begin_array_value<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_array_value(w, first)
    }
    fn end_array_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_array_value(w)
    }
    fn begin_object<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object(w)
    }
    fn end_object<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object(w)
    }
    fn begin_object_key<W: Write + ?Sized>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        self.0.begin_object_key(w, first)
    }
    fn begin_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.begin_object_value(w)
    }
    fn end_object_value<W: Write + ?Sized>(&mut self, w: &mut W) -> io::Result<()> {
        self.0.end_object_value(w)
    }
    fn write_number_str<W: Write + ?Sized>(&mut self, w: &mut W, text: &str) -> io::Result<()> {
        StatusJson.write_number_str(w, text)
    }
    fn write_f64<W: Write + ?Sized>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        StatusJson.write_f64(w, value)
    }
}

impl Formatter for CompactJson {
    fn write_number_str<W: Write + ?Sized>(&mut self, w: &mut W, text: &str) -> io::Result<()> {
        StatusJson.write_number_str(w, text)
    }

    fn write_f64<W: Write + ?Sized>(&mut self, w: &mut W, value: f64) -> io::Result<()> {
        StatusJson.write_f64(w, value)
    }
}

pub fn compact(value: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    value
        .serialize(&mut Serializer::with_formatter(&mut bytes, CompactJson))
        .expect("serialize JSON to memory");
    bytes
}

pub fn canonical(value: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    value
        .serialize(&mut Serializer::with_formatter(
            &mut bytes,
            CanonicalJson(PrettyFormatter::new()),
        ))
        .expect("serialize JSON to memory");
    bytes.push(b'\n');
    bytes
}

pub fn write(value: &Value, mut writer: impl Write) -> io::Result<()> {
    value.serialize(&mut Serializer::with_formatter(&mut writer, StatusJson))?;
    writer.write_all(if cfg!(windows) { b"\r\n" } else { b"\n" })
}

#[test]
fn document_boundaries_include_unicode_keys_and_nested_containers() {
    let check = |input: String, allowed: bool| {
        let result = parse_document(&input, "boundary");
        if allowed {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.unwrap_err().code(), "CS-SEC-002");
        }
    };
    for extra in [0, 1] {
        let text = "語".repeat(MAX_STRING_CHARS + extra);
        check(format!(r#"{{"{text}":null}}"#), extra == 0);
        check(format!(r#""{text}""#), extra == 0);
        check(
            format!("[{}0]", "0,".repeat(MAX_ENTRIES - 1 + extra)),
            extra == 0,
        );
        check(
            format!(
                "{}0{}",
                "[".repeat(MAX_DEPTH + extra),
                "]".repeat(MAX_DEPTH + extra)
            ),
            extra == 0,
        );
        check(
            format!("0{}", " ".repeat(MAX_BYTES - 1 + extra)),
            extra == 0,
        );
    }
    check("[".repeat(10_000), false);
    check(r#"{"escaped":"\"[[[[[]]]]]"}"#.into(), true);
}
