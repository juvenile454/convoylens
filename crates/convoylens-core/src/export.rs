//! Atomic metadata-only CSV and JSON export with fixed allowlist and spreadsheet formula escaping.

use crate::model::Session;
use serde::Serialize;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use thiserror::Error;

pub const EXPORT_FIELDS: &[&str] = &[
    "id",
    "parent_id",
    "relation",
    "source",
    "profile",
    "project",
    "channel",
    "title",
    "agent_type",
    "agent_name",
    "task_label",
    "model",
    "status",
    "live",
    "started_at",
    "updated_at",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "context_tokens",
    "context_limit",
    "cost_usd",
    "cost_kind",
    "cost_scope",
    "message_count",
    "tool_call_count",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Csv,
    Json,
}

#[derive(Debug, Error)]
pub enum ExportError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("CSV error: {0}")]
    Csv(#[from] csv::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Unsupported export format: {0}")]
    UnsupportedFormat(String),
    #[error("Unsafe export target: {0}")]
    UnsafeTarget(String),
}

impl ExportFormat {
    pub fn parse(raw: &str) -> Result<Self, ExportError> {
        match raw.to_ascii_lowercase().as_str() {
            "csv" => Ok(ExportFormat::Csv),
            "json" => Ok(ExportFormat::Json),
            other => Err(ExportError::UnsupportedFormat(other.to_string())),
        }
    }
}

#[derive(Serialize)]
struct ExportRecord<'a> {
    id: &'a str,
    parent_id: Option<&'a str>,
    relation: Option<&'static str>,
    source: &'a str,
    profile: &'a str,
    project: Option<&'a str>,
    channel: Option<&'a str>,
    title: Option<&'a str>,
    agent_type: Option<&'a str>,
    agent_name: Option<&'a str>,
    task_label: Option<&'a str>,
    model: Option<&'a str>,
    status: &'static str,
    live: Option<bool>,
    started_at: Option<f64>,
    updated_at: Option<f64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    context_tokens: Option<u64>,
    context_limit: Option<u64>,
    cost_usd: Option<f64>,
    cost_kind: Option<&'a str>,
    cost_scope: Option<&'static str>,
    message_count: Option<u64>,
    tool_call_count: Option<u64>,
}

fn escape_csv_formula(value: &str) -> String {
    if value.starts_with(['=', '+', '-', '@', '\t', '\r', '\n'])
        || value.trim_start().starts_with(['=', '+', '-', '@'])
    {
        format!("'{value}")
    } else {
        value.to_string()
    }
}

fn opt_str_cell(value: Option<&str>) -> String {
    value.map(escape_csv_formula).unwrap_or_default()
}

fn opt_disp_cell<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map(|v| v.to_string()).unwrap_or_default()
}

fn unsafe_target(reason: &str) -> ExportError {
    ExportError::UnsafeTarget(reason.to_string())
}

/// Validate an export destination before any write:
/// - must name a file (not a directory) and must not be a symbolic link,
/// - an existing parent directory must not be a symbolic link,
/// - must not resolve inside any of `forbidden_roots` (monitored agent directories / app data).
///
/// Returns the validated destination path.
pub fn validate_export_target(
    path: &Path,
    forbidden_roots: &[PathBuf],
) -> Result<PathBuf, ExportError> {
    if path.file_name().is_none() {
        return Err(unsafe_target("export target must be a file path"));
    }
    // Windows device/UNC/verbatim non-disk paths are only compared lexically (they could alias
    // a monitored root) and writing to a share is network access; on Windows a drive letter is
    // required, so nothing is resolved against a (possibly UNC) working directory.
    if let Err(reason) = crate::paths::ensure_local_path(path, "export target") {
        return Err(unsafe_target(&reason));
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(unsafe_target("export target must not be a symbolic link"));
        }
        Ok(meta) if meta.is_dir() => {
            return Err(unsafe_target("export target must be a file path"));
        }
        _ => {}
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        && let Ok(meta) = std::fs::symlink_metadata(parent)
    {
        if meta.file_type().is_symlink() {
            return Err(unsafe_target(
                "export target directory must not be a symbolic link",
            ));
        }
        if !meta.is_dir() {
            return Err(unsafe_target("export target directory is not a directory"));
        }
    }

    if !forbidden_roots.is_empty() {
        let inside = crate::paths::is_within_any(path, forbidden_roots)
            .ok_or_else(|| unsafe_target("export target cannot be resolved"))?;
        if inside {
            return Err(unsafe_target(
                "export target lies inside a monitored agent or ConvoyLens data directory",
            ));
        }
    }
    Ok(path.to_path_buf())
}

/// Export metadata-only session records atomically to `path`. Returns the number of exported rows.
///
/// Rejects symlinked targets / parents; see [`export_rows_guarded`] for the monitored-root check.
pub fn export_rows(
    rows: &[Session],
    path: &Path,
    format: ExportFormat,
    include_task_labels: bool,
) -> Result<usize, ExportError> {
    export_rows_guarded(rows, path, format, include_task_labels, &[])
}

/// Like [`export_rows`], additionally refusing destinations inside any `forbidden_roots`
/// (monitored agent directories, ConvoyLens data directory).
pub fn export_rows_guarded(
    rows: &[Session],
    path: &Path,
    format: ExportFormat,
    include_task_labels: bool,
    forbidden_roots: &[PathBuf],
) -> Result<usize, ExportError> {
    let path = validate_export_target(path, forbidden_roots)?;
    let path = path.as_path();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
        if crate::paths::is_symlink(parent) {
            return Err(unsafe_target(
                "export target directory must not be a symbolic link",
            ));
        }
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }

    match format {
        ExportFormat::Json => {
            let records: Vec<ExportRecord<'_>> = rows
                .iter()
                .map(|r| ExportRecord {
                    id: &r.id,
                    parent_id: r.parent_id.as_deref(),
                    relation: r.relation.map(|rel| rel.as_str()),
                    source: &r.source,
                    profile: &r.profile,
                    project: r.project.as_deref(),
                    channel: r.channel.as_deref(),
                    title: r.title.as_deref(),
                    agent_type: r.agent_type.as_deref(),
                    agent_name: r.agent_name.as_deref(),
                    task_label: if include_task_labels {
                        r.task_label.as_deref()
                    } else {
                        None
                    },
                    model: r.model.as_deref(),
                    status: r.status.as_str(),
                    live: r.live,
                    started_at: r.started_at,
                    updated_at: r.updated_at,
                    input_tokens: r.input_tokens,
                    output_tokens: r.output_tokens,
                    cache_read_tokens: r.cache_read_tokens,
                    cache_write_tokens: r.cache_write_tokens,
                    context_tokens: r.context_tokens,
                    context_limit: r.context_limit,
                    cost_usd: r.cost_usd,
                    cost_kind: r.cost_kind.as_deref(),
                    cost_scope: r.cost_scope.map(|s| s.as_str()),
                    message_count: r.message_count,
                    tool_call_count: r.tool_call_count,
                })
                .collect();
            let mut writer = BufWriter::new(&mut tmp);
            serde_json::to_writer_pretty(&mut writer, &records)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
        ExportFormat::Csv => {
            let mut wtr = csv::Writer::from_writer(&mut tmp);
            wtr.write_record(EXPORT_FIELDS)?;
            for r in rows {
                let task_label = if include_task_labels {
                    r.task_label.as_deref()
                } else {
                    None
                };
                wtr.write_record([
                    escape_csv_formula(&r.id),
                    opt_str_cell(r.parent_id.as_deref()),
                    opt_str_cell(r.relation.map(|rel| rel.as_str())),
                    escape_csv_formula(&r.source),
                    escape_csv_formula(&r.profile),
                    opt_str_cell(r.project.as_deref()),
                    opt_str_cell(r.channel.as_deref()),
                    opt_str_cell(r.title.as_deref()),
                    opt_str_cell(r.agent_type.as_deref()),
                    opt_str_cell(r.agent_name.as_deref()),
                    opt_str_cell(task_label),
                    opt_str_cell(r.model.as_deref()),
                    r.status.as_str().to_string(),
                    opt_disp_cell(r.live),
                    opt_disp_cell(r.started_at),
                    opt_disp_cell(r.updated_at),
                    opt_disp_cell(r.input_tokens),
                    opt_disp_cell(r.output_tokens),
                    opt_disp_cell(r.cache_read_tokens),
                    opt_disp_cell(r.cache_write_tokens),
                    opt_disp_cell(r.context_tokens),
                    opt_disp_cell(r.context_limit),
                    opt_disp_cell(r.cost_usd),
                    opt_str_cell(r.cost_kind.as_deref()),
                    opt_str_cell(r.cost_scope.map(|s| s.as_str())),
                    opt_disp_cell(r.message_count),
                    opt_disp_cell(r.tool_call_count),
                ])?;
            }
            wtr.flush()?;
        }
    }

    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(rows.len())
}
