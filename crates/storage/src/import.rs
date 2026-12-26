//! TinyTuya `devices.json` parser, per-entry validation, and masked preview.

use crate::error::StorageError;
use crate::secrets::LocalKey;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::fmt::Write as _;
use tuya_domain::trace::mask_identifier;

/// Reason an entry in `devices.json` was rejected during import validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportIssueKind {
    MalformedEntry,
    MissingField,
    DuplicateVendorId,
}

/// Per-entry validation error reported alongside valid preview rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportIssue {
    pub index: usize,
    pub masked_vendor_id: Option<String>,
    pub kind: ImportIssueKind,
    pub detail: String,
}

/// Redacted preview row safe to render in CLI, GTK, or logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreviewEntry {
    pub index: usize,
    pub name: String,
    pub masked_vendor_id: String,
    pub masked_product_id: Option<String>,
    pub protocol: Option<String>,
    pub host_hint: Option<String>,
}

/// Full redacted preview produced before asking the user for a target home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    pub entries: Vec<ImportPreviewEntry>,
    pub issues: Vec<ImportIssue>,
}

impl ImportPreview {
    /// Render a human-readable table using only masked identifiers (no keys).
    pub fn format_table(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "import preview: {} valid, {} issue(s)",
            self.entries.len(),
            self.issues.len()
        );
        for entry in &self.entries {
            let product = entry.masked_product_id.as_deref().unwrap_or("-");
            let protocol = entry.protocol.as_deref().unwrap_or("unknown");
            let _ = writeln!(
                out,
                "  [{}] name={} vendor={} product={} protocol={}",
                entry.index, entry.name, entry.masked_vendor_id, product, protocol
            );
        }
        for issue in &self.issues {
            let id = issue.masked_vendor_id.as_deref().unwrap_or("-");
            let _ = writeln!(
                out,
                "  [{}] issue={:?} vendor={} detail={}",
                issue.index, issue.kind, id, issue.detail
            );
        }
        out
    }
}

/// Validated device candidate ready for explicit enrollment into a chosen home.
#[derive(Debug, Clone)]
pub struct ImportCandidate {
    pub index: usize,
    pub(crate) vendor_id: String,
    pub(crate) name: String,
    pub(crate) product_id: Option<String>,
    pub(crate) protocol: Option<String>,
    pub(crate) host_hint: Option<String>,
    pub(crate) local_key: LocalKey,
}

impl ImportCandidate {
    pub fn masked_vendor_id(&self) -> String {
        mask_identifier(&self.vendor_id)
    }
}

/// Parsed export holding redacted preview metadata and validated candidates.
#[derive(Debug, Clone)]
pub struct ImportBatch {
    preview: ImportPreview,
    candidates: Vec<ImportCandidate>,
}

impl ImportBatch {
    pub fn preview(&self) -> &ImportPreview {
        &self.preview
    }

    pub fn candidates(&self) -> &[ImportCandidate] {
        &self.candidates
    }
}

#[derive(Deserialize)]
struct RawTinyTuyaEntry {
    id: Option<String>,
    name: Option<String>,
    key: Option<String>,
    #[serde(alias = "productKey")]
    product_id: Option<String>,
    version: Option<Value>,
    ip: Option<String>,
}

/// Parse TinyTuya `devices.json` and validate each entry independently.
pub fn parse_tinytuya_export(raw_json: &str) -> Result<ImportBatch, StorageError> {
    let items: Vec<Value> = serde_json::from_str(raw_json)
        .map_err(|err| StorageError::InvalidImportJson(err.to_string()))?;

    let mut seen_vendor_ids = HashSet::new();
    let mut entries = Vec::new();
    let mut issues = Vec::new();
    let mut candidates = Vec::new();

    for (index, item) in items.into_iter().enumerate() {
        let raw: RawTinyTuyaEntry = match serde_json::from_value(item) {
            Ok(parsed) => parsed,
            Err(err) => {
                issues.push(ImportIssue {
                    index,
                    masked_vendor_id: None,
                    kind: ImportIssueKind::MalformedEntry,
                    detail: format!("entry is not a valid TinyTuya device object: {err}"),
                });
                continue;
            }
        };

        let vendor_id = match clean_required(raw.id, "id") {
            Ok(v) if !v.chars().any(|c| c.is_whitespace() || c.is_control()) => v,
            Ok(_) => {
                issues.push(ImportIssue {
                    index,
                    masked_vendor_id: None,
                    kind: ImportIssueKind::MalformedEntry,
                    detail: "id must not contain whitespace or control characters".to_owned(),
                });
                continue;
            }
            Err(msg) => {
                issues.push(ImportIssue {
                    index,
                    masked_vendor_id: None,
                    kind: ImportIssueKind::MissingField,
                    detail: msg,
                });
                continue;
            }
        };
        let masked_vendor_id = mask_identifier(&vendor_id);

        if !seen_vendor_ids.insert(vendor_id.clone()) {
            issues.push(ImportIssue {
                index,
                masked_vendor_id: Some(masked_vendor_id),
                kind: ImportIssueKind::DuplicateVendorId,
                detail: "duplicate device id in import file".to_owned(),
            });
            continue;
        }

        let name = match clean_required(raw.name, "name") {
            Ok(n) if !n.chars().any(char::is_control) => n,
            Ok(_) => {
                issues.push(ImportIssue {
                    index,
                    masked_vendor_id: Some(masked_vendor_id),
                    kind: ImportIssueKind::MalformedEntry,
                    detail: "name must not contain control characters".to_owned(),
                });
                continue;
            }
            Err(msg) => {
                issues.push(ImportIssue {
                    index,
                    masked_vendor_id: Some(masked_vendor_id),
                    kind: ImportIssueKind::MissingField,
                    detail: msg,
                });
                continue;
            }
        };

        let local_key = match clean_required(raw.key, "key").and_then(|k| {
            LocalKey::new(k).ok_or_else(|| "key must not contain control characters".to_owned())
        }) {
            Ok(k) => k,
            Err(msg) => {
                issues.push(ImportIssue {
                    index,
                    masked_vendor_id: Some(masked_vendor_id),
                    kind: ImportIssueKind::MissingField,
                    detail: msg,
                });
                continue;
            }
        };

        let protocol = match parse_protocol(raw.version) {
            Ok(v) => v,
            Err(msg) => {
                issues.push(ImportIssue {
                    index,
                    masked_vendor_id: Some(masked_vendor_id),
                    kind: ImportIssueKind::MalformedEntry,
                    detail: msg,
                });
                continue;
            }
        };

        let product_id = clean_optional(raw.product_id);
        let host_hint = clean_optional(raw.ip);
        entries.push(ImportPreviewEntry {
            index,
            name: name.clone(),
            masked_vendor_id: masked_vendor_id.clone(),
            masked_product_id: product_id.as_deref().map(mask_identifier),
            protocol: protocol.clone(),
            host_hint: host_hint.clone(),
        });
        candidates.push(ImportCandidate {
            index,
            vendor_id,
            name,
            product_id,
            protocol,
            host_hint,
            local_key,
        });
    }

    Ok(ImportBatch {
        preview: ImportPreview { entries, issues },
        candidates,
    })
}

fn clean_required(value: Option<String>, field: &str) -> Result<String, String> {
    let trimmed = value
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required field '{field}'"))?;
    Ok(trimmed)
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn parse_protocol(value: Option<Value>) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(clean_optional(Some(s))),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(_) => Err("version must be a string or number".to_owned()),
    }
}
