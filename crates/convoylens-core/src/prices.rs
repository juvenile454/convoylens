//! Optional public OpenRouter model price catalog; never calls an LLM.

use crate::model::{ModelUsage, Session};
use regex::Regex;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::OnceLock;
#[cfg(feature = "network")]
use std::time::{SystemTime, UNIX_EPOCH};
use tempfile::NamedTempFile;
use thiserror::Error;

pub const STALE_DAYS: f64 = 30.0;
#[cfg(feature = "network")]
const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/models";
#[cfg(feature = "network")]
const MAX_RESPONSE_BYTES: u64 = 8_000_000;
#[cfg(feature = "network")]
const USER_AGENT: &str = concat!("ConvoyLens/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Error)]
pub enum PriceError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Network refresh error: {0}")]
    Network(String),
    #[error("Invalid OpenRouter price catalog")]
    InvalidCatalog,
    #[error("Price catalog path unavailable (no valid data directory)")]
    NoCatalogPath,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ModelPricing {
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub completion: Option<String>,
    #[serde(default)]
    pub input_cache_read: Option<String>,
    #[serde(default)]
    pub input_cache_write: Option<String>,
    #[serde(default)]
    pub request: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CatalogModel {
    #[serde(default)]
    pub pricing: ModelPricing,
    #[serde(default)]
    pub context_length: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CatalogData {
    #[serde(default)]
    pub fetched_at: Option<f64>,
    #[serde(default)]
    pub models: BTreeMap<String, CatalogModel>,
}

fn normalize_model_leaf(leaf: &str) -> String {
    static CONTEXT_RE: OnceLock<Regex> = OnceLock::new();
    static CLAUDE_V4_MINOR_RE: OnceLock<Regex> = OnceLock::new();
    static CLAUDE_V4_MAJOR_RE: OnceLock<Regex> = OnceLock::new();
    static CLAUDE_V3_RE: OnceLock<Regex> = OnceLock::new();

    let ctx_re = CONTEXT_RE.get_or_init(|| {
        Regex::new(r"(?i)\[\d+[km]\]$").expect("static context window regex must compile")
    });
    let v4_minor_re = CLAUDE_V4_MINOR_RE.get_or_init(|| {
        Regex::new(r"^(claude-(?:opus|sonnet|haiku|fable))-(\d+)-(\d{1,2})(?:-\d{8})?$")
            .expect("static claude v4 minor regex must compile")
    });
    let v4_major_re = CLAUDE_V4_MAJOR_RE.get_or_init(|| {
        Regex::new(r"^(claude-(?:opus|sonnet|haiku|fable))-(\d+)-\d{8}$")
            .expect("static claude v4 major regex must compile")
    });
    let v3_re = CLAUDE_V3_RE.get_or_init(|| {
        Regex::new(r"^claude-(\d+)-(\d{1,2})-(opus|sonnet|haiku)(?:-\d{8})?$")
            .expect("static claude v3 regex must compile")
    });

    let stripped = ctx_re.replace(leaf.trim(), "");
    if let Some(caps) = v4_major_re.captures(&stripped) {
        format!("{}-{}", &caps[1], &caps[2])
    } else if let Some(caps) = v4_minor_re.captures(&stripped) {
        format!("{}-{}.{}", &caps[1], &caps[2], &caps[3])
    } else if let Some(caps) = v3_re.captures(&stripped) {
        format!("claude-{}.{}-{}", &caps[1], &caps[2], &caps[3])
    } else {
        stripped.into_owned()
    }
}

/// Normalize Anthropic dashed version suffixes, Claude 3.x/4.x date tags, optional provider prefixes,
/// and context window tags:
/// - `claude-opus-4-7-20260101[200k]` -> `claude-opus-4.7`
/// - `claude-sonnet-4-20250514` -> `claude-sonnet-4`
/// - `claude-3-5-sonnet-20241022` -> `claude-3.5-sonnet`
/// - `anthropic/claude-sonnet-4-5-20250929` -> `anthropic/claude-sonnet-4.5`
pub fn normalize_model(name: &str) -> String {
    let trimmed = name.trim();
    if let Some((provider, rest)) = trimmed.split_once('/') {
        format!("{provider}/{}", normalize_model_leaf(rest))
    } else {
        normalize_model_leaf(trimmed)
    }
}

/// Default catalog path inside the resolved application data directory.
/// Returns `None` when the data directory is unavailable or its override is invalid.
pub fn default_catalog_path() -> Option<PathBuf> {
    crate::paths::default_catalog_path()
}

#[derive(Debug, Clone)]
pub struct PriceCatalog {
    pub path: Option<PathBuf>,
    pub data: CatalogData,
    pub aliases: BTreeMap<String, String>,
}

impl PriceCatalog {
    pub fn load(path: Option<PathBuf>, aliases: BTreeMap<String, String>) -> Self {
        let path = path.or_else(default_catalog_path);
        let data = path
            .as_deref()
            .and_then(|p| {
                crate::paths::read_data_file_to_string(p, crate::paths::MAX_PRICE_CATALOG_BYTES)
                    .ok()
            })
            .and_then(|txt| serde_json::from_str::<CatalogData>(&txt).ok())
            .unwrap_or_default();
        Self {
            path,
            data,
            aliases,
        }
    }

    /// Non-persistent catalog (no backing file); used when no valid data directory exists so the
    /// real user home is never touched. [`Self::apply_catalog`] returns `NoCatalogPath`.
    pub fn in_memory(aliases: BTreeMap<String, String>) -> Self {
        Self {
            path: None,
            data: CatalogData::default(),
            aliases,
        }
    }

    pub fn set_aliases(&mut self, aliases: BTreeMap<String, String>) {
        self.aliases = aliases;
    }

    pub fn catalog_age_days(&self, now: f64) -> Option<f64> {
        let fetched = self.data.fetched_at?;
        if !fetched.is_finite() || !now.is_finite() {
            return None;
        }
        Some((now - fetched) / 86_400.0)
    }

    pub fn is_stale(&self, now: f64) -> bool {
        self.catalog_age_days(now)
            .is_some_and(|age| age > STALE_DAYS)
    }

    pub fn model_count(&self) -> usize {
        self.data.models.len()
    }

    /// Explicitly fetch the public OpenRouter model catalog without mutating local state.
    /// This is the ONLY network call in ConvoyLens.
    #[cfg(feature = "network")]
    pub fn fetch_remote() -> Result<CatalogData, PriceError> {
        #[derive(Deserialize)]
        struct RawModel {
            id: String,
            #[serde(default)]
            pricing: Option<ModelPricing>,
            #[serde(default)]
            context_length: Option<u64>,
        }
        #[derive(Deserialize)]
        struct RawResp {
            data: Vec<RawModel>,
        }

        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(20)))
            .https_only(true)
            // Host binding: never follow redirects away from the fixed OpenRouter endpoint.
            .max_redirects(0)
            .build()
            .new_agent();
        let mut resp = agent
            .get(OPENROUTER_URL)
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|e| PriceError::Network(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(PriceError::Network(format!(
                "unexpected HTTP status {} (redirects are not followed)",
                resp.status().as_u16()
            )));
        }

        let raw: RawResp = resp
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_json()
            .map_err(|e| PriceError::Network(e.to_string()))?;

        let mut models = BTreeMap::new();
        for item in raw.data {
            let id = item.id.trim();
            if id.is_empty() {
                continue;
            }
            models.insert(
                id.to_string(),
                CatalogModel {
                    pricing: item.pricing.unwrap_or_default(),
                    context_length: item.context_length,
                },
            );
        }
        if models.is_empty() {
            return Err(PriceError::InvalidCatalog);
        }

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);

        Ok(CatalogData {
            fetched_at: Some(now),
            models,
        })
    }

    /// Persist and install a freshly fetched catalog atomically.
    pub fn apply_catalog(&mut self, catalog: CatalogData) -> Result<usize, PriceError> {
        let target = self.path.as_deref().ok_or(PriceError::NoCatalogPath)?;
        save_atomic(target, &catalog)?;
        let count = catalog.models.len();
        self.data = catalog;
        Ok(count)
    }

    /// Explicitly fetch and persist the public OpenRouter model catalog.
    #[cfg(feature = "network")]
    pub fn refresh(&mut self) -> Result<usize, PriceError> {
        let catalog = Self::fetch_remote()?;
        self.apply_catalog(catalog)
    }

    /// Match a local model name to a catalog entry (exact -> alias -> normalized -> normalized alias -> unique suffix).
    pub fn match_model<'a>(&'a self, model: Option<&str>) -> Option<(&'a str, &'a CatalogModel)> {
        let model = model?.trim();
        if model.is_empty() {
            return None;
        }
        if let Some((k, v)) = self.data.models.get_key_value(model) {
            return Some((k.as_str(), v));
        }
        if let Some(alias) = self.aliases.get(model)
            && let Some((k, v)) = self.data.models.get_key_value(alias)
        {
            return Some((k.as_str(), v));
        }
        let normalized = normalize_model(model);
        if let Some((k, v)) = self.data.models.get_key_value(&normalized) {
            return Some((k.as_str(), v));
        }
        if let Some(alias) = self.aliases.get(&normalized)
            && let Some((k, v)) = self.data.models.get_key_value(alias)
        {
            return Some((k.as_str(), v));
        }
        if normalized.contains('/') {
            return None;
        }
        let mut found: Option<(&str, &CatalogModel)> = None;
        for (k, v) in &self.data.models {
            let suffix = k.split_once('/').map_or(k.as_str(), |(_, s)| s);
            if suffix == normalized {
                if found.is_some() {
                    return None; // Ambiguous suffix match
                }
                found = Some((k.as_str(), v));
            }
        }
        found
    }

    /// Look up the catalog's reported context window length for `model`.
    pub fn context_length_for(&self, model: Option<&str>) -> Option<u64> {
        self.match_model(model)
            .and_then(|(_, entry)| entry.context_length.filter(|&n| n > 0))
    }

    /// Estimate session comparison cost in USD with checked Decimal precision.
    ///
    /// Returns `None` if model is mixed without complete per-model accounting, if cache split
    /// is unknown/inconsistent, if per-request fees are non-zero, or on Decimal overflow.
    /// Missing `cache_write_tokens` (`None`) is treated as `0` ONLY when the matched catalog
    /// model defines no `input_cache_write` pricing rate (or `"0"`).
    pub fn estimate_session(&self, row: &Session) -> Option<f64> {
        if let Some(ref usage) = row.model_usage
            && !usage.is_empty()
        {
            if !ledger_matches_session(row, usage) {
                return None;
            }
            let mut sum = Decimal::ZERO;
            for item in usage {
                let part = self.estimate_parts(
                    Some(item.model.as_str()),
                    item.input_tokens?,
                    item.output_tokens?,
                    item.cache_read_tokens?,
                    item.cache_write_tokens,
                )?;
                sum = sum.checked_add(part)?;
            }
            return sum.to_f64().filter(|f| f.is_finite());
        }
        if row.mixed_model {
            return None;
        }
        self.estimate_parts(
            row.model.as_deref(),
            row.input_tokens?,
            row.output_tokens?,
            row.cache_read_tokens?,
            row.cache_write_tokens,
        )?
        .to_f64()
        .filter(|f| f.is_finite())
    }

    fn estimate_parts(
        &self,
        model: Option<&str>,
        input: u64,
        output: u64,
        cache_read: u64,
        cache_write_opt: Option<u64>,
    ) -> Option<Decimal> {
        let (_, entry) = self.match_model(model)?;
        let cache_write = match cache_write_opt {
            Some(cw) => cw,
            None => {
                // Only treat missing cache_write as 0 when the model itself has no cache-write fee
                let has_cw_rate = entry
                    .pricing
                    .input_cache_write
                    .as_deref()
                    .and_then(parse_rate)
                    .is_some_and(|r| !r.is_zero());
                if has_cw_rate {
                    return None;
                }
                0
            }
        };

        let cached = cache_read.checked_add(cache_write)?;
        if cached > input {
            return None;
        }
        let req_rate = parse_rate(entry.pricing.request.as_deref().unwrap_or("0"))?;
        if !req_rate.is_zero() {
            return None;
        }
        let prompt_rate = parse_rate(entry.pricing.prompt.as_deref()?)?;
        let completion_rate = parse_rate(entry.pricing.completion.as_deref()?)?;

        let fresh = input - cached;
        let fresh_cost = Decimal::from(fresh).checked_mul(prompt_rate)?;
        let out_cost = Decimal::from(output).checked_mul(completion_rate)?;
        let mut cost = fresh_cost.checked_add(out_cost)?;
        if cache_read > 0 {
            let cr_rate = parse_rate(entry.pricing.input_cache_read.as_deref()?)?;
            let cr_cost = Decimal::from(cache_read).checked_mul(cr_rate)?;
            cost = cost.checked_add(cr_cost)?;
        }
        if cache_write > 0 {
            let cw_rate = parse_rate(entry.pricing.input_cache_write.as_deref()?)?;
            let cw_cost = Decimal::from(cache_write).checked_mul(cw_rate)?;
            cost = cost.checked_add(cw_cost)?;
        }
        Some(cost)
    }
}

fn ledger_matches_session(row: &Session, usage: &[ModelUsage]) -> bool {
    let check_required = |target: Option<u64>, extract: fn(&ModelUsage) -> Option<u64>| -> bool {
        let Some(expected) = target else { return false };
        let mut sum: u64 = 0;
        for item in usage {
            let Some(v) = extract(item) else { return false };
            sum = match sum.checked_add(v) {
                Some(s) => s,
                None => return false,
            };
        }
        sum == expected
    };
    let check_cache_write = |target: Option<u64>| -> bool {
        match target {
            Some(expected) => {
                let mut sum: u64 = 0;
                for item in usage {
                    let Some(v) = item.cache_write_tokens else {
                        return false;
                    };
                    sum = match sum.checked_add(v) {
                        Some(s) => s,
                        None => return false,
                    };
                }
                sum == expected
            }
            None => usage.iter().all(|item| item.cache_write_tokens.is_none()),
        }
    };
    check_required(row.input_tokens, |u| u.input_tokens)
        && check_required(row.output_tokens, |u| u.output_tokens)
        && check_required(row.cache_read_tokens, |u| u.cache_read_tokens)
        && check_cache_write(row.cache_write_tokens)
}

fn parse_rate(raw: &str) -> Option<Decimal> {
    let value = Decimal::from_str(raw.trim()).ok()?;
    if value.is_sign_negative() {
        return None;
    }
    Some(value)
}

fn save_atomic(path: &Path, catalog: &CatalogData) -> Result<(), PriceError> {
    if crate::paths::is_symlink(path) {
        return Err(PriceError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to overwrite a symbolic link price catalog",
        )));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        crate::paths::ensure_safe_dir(parent)?;
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(dir)?;
    let json = serde_json::to_string(catalog)?;
    tmp.write_all(json.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| PriceError::Io(e.error))?;
    Ok(())
}
