//! Persistent user settings (`<data dir>/settings.json`, see [`crate::paths`]) with atomic writes
//! and schema tolerance.

use crate::paths;
use crate::sources::Role;
use crate::view::{ViewState, clamp_custom_hours};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;
#[cfg(test)]
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

/// Default settings path inside the resolved application data directory.
/// Returns `None` when the data directory is unavailable or its override is invalid.
pub fn default_settings_path() -> Option<PathBuf> {
    paths::default_settings_path()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutSettings {
    #[serde(default = "default_layout_v")]
    pub v: u32,
    #[serde(default = "default_true")]
    pub sidebar: bool,
    #[serde(default = "default_true")]
    pub inspector: bool,
    #[serde(default = "default_inspector_width")]
    pub inspector_width: u32,
    #[serde(default = "default_timeline_height")]
    pub timeline_height: u32,
}

fn default_layout_v() -> u32 {
    2
}
fn default_true() -> bool {
    true
}
fn default_inspector_width() -> u32 {
    380
}
fn default_timeline_height() -> u32 {
    210
}
fn default_timeline_window() -> u64 {
    21_600
}
fn default_sort() -> (String, bool) {
    ("latest".to_string(), true)
}
fn default_ui_scale() -> f64 {
    1.0
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            v: default_layout_v(),
            sidebar: true,
            inspector: true,
            inspector_width: default_inspector_width(),
            timeline_height: default_timeline_height(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub view: ViewState,
    #[serde(default = "default_true")]
    pub show_task_labels: bool,
    #[serde(default = "default_true")]
    pub timeline: bool,
    #[serde(default = "default_timeline_window")]
    pub timeline_window: u64,
    #[serde(default)]
    pub notify: bool,
    #[serde(default = "default_sort")]
    pub sort: (String, bool),
    #[serde(default)]
    pub columns: BTreeMap<String, u32>,
    #[serde(default)]
    pub layout: LayoutSettings,
    #[serde(default = "default_ui_scale")]
    pub ui_scale: f64,
    #[serde(default)]
    pub compact: bool,
    /// Optional local-model -> OpenRouter catalog ID overrides.
    #[serde(default)]
    pub model_aliases: BTreeMap<String, String>,
    /// User-chosen agent locations per adapter ID. Only the desktop
    /// backend changes this list (`pick_agent_location` / `remove_agent_location`); a value sent
    /// with `save_settings_cmd` is ignored and the stored raw list is written back verbatim.
    /// Paths only, never contents.
    #[serde(default, skip_serializing_if = "AgentLocations::nothing_to_write")]
    pub agent_locations: AgentLocations,
    /// Preserve unknown keys from newer versions or v1 settings seamlessly.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            view: ViewState::default(),
            show_task_labels: true,
            timeline: true,
            timeline_window: default_timeline_window(),
            notify: false,
            sort: default_sort(),
            columns: BTreeMap::new(),
            layout: LayoutSettings::default(),
            ui_scale: 1.0,
            compact: false,
            model_aliases: BTreeMap::new(),
            agent_locations: AgentLocations::default(),
            extra: BTreeMap::new(),
        }
    }
}

/// Maximum number of custom locations per adapter.
pub const MAX_AGENT_LOCATIONS_PER_ADAPTER: usize = 8;

/// One user-chosen agent location: an absolute local path and its role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentLocationEntry {
    pub path: String,
    pub role: Role,
}

/// `agent_locations` from `settings.json`: `{ "<adapter id>": [{ "path": "…", "role": "…" }] }`.
///
/// Parsing never fails: an entry that is not `{path: string, role: <known role>}` (or an
/// adapter value that is not a list) is counted in `malformed` under its adapter key, so one
/// hand-edited entry never discards the rest of the settings. Whether an adapter, a role or a
/// path is *allowed* is decided by the shared validation at load time
/// (`convoylens_adapters::locations::validate_agent_locations`); this type only checks the
/// shape.
///
/// **No entry is ever dropped silently.** A value read from `settings.json` keeps
/// its raw JSON and is written back **verbatim**, including malformed entries, entries the
/// validation ignores and entries beyond the limit; only [`AgentLocations::push`] and
/// [`AgentLocations::remove_path`] (the backend's add/remove commands) change it. `entries` and
/// `malformed` are the parsed view of that raw value; a value built in code (no raw JSON) is
/// written from `entries`.
#[derive(Debug, Clone, Default)]
pub struct AgentLocations {
    /// Well-formed entries per adapter key, in file order (parsed view).
    pub entries: BTreeMap<String, Vec<AgentLocationEntry>>,
    /// Number of malformed entries per adapter key (`""` when `agent_locations` itself is not
    /// an object). Keys are raw file text: callers must not echo unknown keys.
    pub malformed: BTreeMap<String, usize>,
    /// The value exactly as read from `settings.json` (`None` when built in code).
    raw: Option<Value>,
}

/// Why [`AgentLocations::push`] cannot add an entry without rewriting a hand-edited value
/// (the text never contains a path).
pub const REASON_LOCATIONS_NOT_EDITABLE: &str =
    "agent_locations in settings.json is not a list for this adapter; fix or remove it there first";

impl AgentLocations {
    /// `true` when there is no well-formed entry (parsed view).
    pub fn is_empty(&self) -> bool {
        self.entries.values().all(Vec::is_empty)
    }

    /// `true` when nothing has to be written back (`skip_serializing_if`): no raw value (or an
    /// empty/`null` one) and no entry. A hand-edited value that is not an object, or adapter
    /// values that are not lists, are written back verbatim.
    pub fn nothing_to_write(&self) -> bool {
        match &self.raw {
            Some(Value::Null) => true,
            Some(Value::Object(map)) => map
                .values()
                .all(|v| matches!(v, Value::Array(items) if items.is_empty())),
            Some(_) => false,
            None => self.is_empty(),
        }
    }

    /// Lenient conversion from JSON (see the type docs). The raw value is kept verbatim.
    pub fn from_value(value: Value) -> Self {
        let mut out = Self::parse_view(&value);
        out.raw = Some(value);
        out
    }

    /// Only the given well-formed entries (no raw JSON; e.g. the effective list shown to the
    /// frontend).
    pub fn from_entries(entries: BTreeMap<String, Vec<AgentLocationEntry>>) -> Self {
        Self {
            entries,
            malformed: BTreeMap::new(),
            raw: None,
        }
    }

    /// The JSON written back: the raw value when there is one, otherwise `entries`.
    pub fn to_value(&self) -> Value {
        match &self.raw {
            Some(value) => value.clone(),
            None => {
                let mut map = serde_json::Map::new();
                for (adapter, list) in &self.entries {
                    if !list.is_empty() {
                        map.insert(
                            adapter.clone(),
                            serde_json::to_value(list).unwrap_or(Value::Array(Vec::new())),
                        );
                    }
                }
                Value::Object(map)
            }
        }
    }

    fn parse_view(value: &Value) -> Self {
        let mut out = Self::default();
        let Value::Object(map) = value else {
            if !value.is_null() {
                out.malformed.insert(String::new(), 1);
            }
            return out;
        };
        for (adapter, list) in map {
            let Value::Array(items) = list else {
                *out.malformed.entry(adapter.clone()).or_default() += 1;
                continue;
            };
            for item in items {
                match serde_json::from_value::<AgentLocationEntry>(item.clone()) {
                    Ok(entry) => out.entries.entry(adapter.clone()).or_default().push(entry),
                    Err(_) => *out.malformed.entry(adapter.clone()).or_default() += 1,
                }
            }
        }
        out
    }

    /// Re-derive the parsed view after a change of the raw value.
    fn reparse(&mut self) {
        let raw = self.raw.take().unwrap_or(Value::Null);
        *self = Self::parse_view(&raw);
        self.raw = Some(raw);
    }

    /// Append `entry` for `adapter_id`, keeping every other entry verbatim (add command).
    /// Refused (nothing changes) when the hand-edited value for this adapter, or the whole
    /// value, is not a list/object.
    pub fn push(
        &mut self,
        adapter_id: &str,
        entry: AgentLocationEntry,
    ) -> Result<(), &'static str> {
        let mut raw = self.to_value();
        if raw.is_null() {
            raw = Value::Object(serde_json::Map::new());
        }
        let Value::Object(map) = &mut raw else {
            return Err(REASON_LOCATIONS_NOT_EDITABLE);
        };
        let item = serde_json::to_value(&entry).map_err(|_| REASON_LOCATIONS_NOT_EDITABLE)?;
        match map
            .entry(adapter_id.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            Value::Array(items) => items.push(item),
            _ => return Err(REASON_LOCATIONS_NOT_EDITABLE),
        }
        self.raw = Some(raw);
        self.reparse();
        Ok(())
    }

    /// Remove every entry of `adapter_id` whose `path` is exactly `path` (remove command),
    /// keeping everything else verbatim. Returns the number of removed entries. An adapter list
    /// that becomes empty is dropped; an object that becomes empty is not written.
    pub fn remove_path(&mut self, adapter_id: &str, path: &str) -> usize {
        let mut raw = self.to_value();
        let Value::Object(map) = &mut raw else {
            return 0;
        };
        let Some(Value::Array(items)) = map.get_mut(adapter_id) else {
            return 0;
        };
        let before = items.len();
        items.retain(|item| item.get("path").and_then(Value::as_str) != Some(path));
        let removed = before - items.len();
        if removed == 0 {
            return 0;
        }
        if items.is_empty() {
            map.remove(adapter_id);
        }
        self.raw = Some(raw);
        self.reparse();
        removed
    }
}

impl PartialEq for AgentLocations {
    /// Equal when they would write the same JSON.
    fn eq(&self, other: &Self) -> bool {
        self.to_value() == other.to_value()
    }
}

impl Eq for AgentLocations {}

impl Serialize for AgentLocations {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AgentLocations {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::from_value(Value::deserialize(deserializer)?))
    }
}

/// Clamp UI scale safely into `[0.75, 2.0]`, replacing NaN/Inf with `1.0`.
pub fn clamp_ui_scale(scale: f64) -> f64 {
    if !scale.is_finite() {
        1.0
    } else {
        scale.clamp(0.75, 2.0)
    }
}

/// Defaults for a settings file that exists but cannot be read or parsed. The user may have
/// turned task labels off in the lost file, so they stay hidden (privacy-conservative); every
/// other field uses the regular defaults.
fn conservative_defaults() -> AppSettings {
    AppSettings {
        show_task_labels: false,
        ..AppSettings::default()
    }
}

fn parse_settings_resilient(text: &str) -> AppSettings {
    if let Ok(mut parsed) = serde_json::from_str::<AppSettings>(text) {
        parsed.ui_scale = clamp_ui_scale(parsed.ui_scale);
        parsed.view.custom_hours = parsed.view.custom_hours.map(clamp_custom_hours);
        return parsed;
    }

    // Per-field resilient fallback so one unknown future enum variant or null field
    // never discards the rest of the user's persisted settings.
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
        return conservative_defaults();
    };
    let mut out = AppSettings::default();
    for (key, val) in map {
        match key.as_str() {
            "view" => {
                if let Ok(v) = serde_json::from_value::<ViewState>(val) {
                    out.view = v;
                }
            }
            "show_task_labels" => {
                // A present but unusable value hides labels instead of falling back to `true`.
                out.show_task_labels = val.as_bool().unwrap_or(false);
            }
            "timeline" => {
                if let Some(b) = val.as_bool() {
                    out.timeline = b;
                }
            }
            "timeline_window" => {
                if let Some(n) = val.as_u64() {
                    out.timeline_window = n;
                }
            }
            "notify" => {
                if let Some(b) = val.as_bool() {
                    out.notify = b;
                }
            }
            "sort" => {
                if let Ok(s) = serde_json::from_value::<(String, bool)>(val) {
                    out.sort = s;
                }
            }
            "columns" => {
                if let Ok(c) = serde_json::from_value::<BTreeMap<String, u32>>(val) {
                    out.columns = c;
                }
            }
            "layout" => {
                if let Ok(l) = serde_json::from_value::<LayoutSettings>(val) {
                    out.layout = l;
                }
            }
            "ui_scale" => {
                if let Some(f) = val.as_f64() {
                    out.ui_scale = clamp_ui_scale(f);
                }
            }
            "compact" => {
                if let Some(b) = val.as_bool() {
                    out.compact = b;
                }
            }
            "model_aliases" => {
                if let Ok(a) = serde_json::from_value::<BTreeMap<String, String>>(val) {
                    out.model_aliases = a;
                }
            }
            "agent_locations" => {
                out.agent_locations = AgentLocations::from_value(val);
            }
            _ => {
                out.extra.insert(key, val);
            }
        }
    }
    out.ui_scale = clamp_ui_scale(out.ui_scale);
    out.view.custom_hours = out.view.custom_hours.map(clamp_custom_hours);
    out
}

/// Load settings merged with defaults.
///
/// A missing file (or an unavailable data directory) is a first start and returns the defaults.
/// An existing file that cannot be read or is not a JSON object returns the defaults with task
/// labels hidden; a file with individually broken fields keeps every readable field.
pub fn load_settings(path: Option<&Path>) -> AppSettings {
    let owned_default;
    let target = match path {
        Some(p) => p,
        None => {
            let Some(p) = default_settings_path() else {
                return AppSettings::default();
            };
            owned_default = p;
            &owned_default
        }
    };
    // Only a regular, non-link file is read: a FIFO or device named `settings.json` must never
    // block the start; it is treated like an unreadable file.
    match crate::paths::read_data_file_to_string(target, crate::paths::MAX_SETTINGS_BYTES) {
        Ok(text) => parse_settings_resilient(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => AppSettings::default(),
        Err(_) => conservative_defaults(),
    }
}

/// Persist settings atomically (temp file in parent dir + sync + rename).
pub fn save_settings(settings: &AppSettings, path: Option<&Path>) -> Result<(), std::io::Error> {
    let owned_default;
    let target = match path {
        Some(p) => p,
        None => {
            owned_default = default_settings_path().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "data directory unavailable for settings persistence",
                )
            })?;
            &owned_default
        }
    };
    let mut sanitized = settings.clone();
    sanitized.ui_scale = clamp_ui_scale(sanitized.ui_scale);
    sanitized.view.custom_hours = sanitized.view.custom_hours.map(clamp_custom_hours);

    let json = serde_json::to_string_pretty(&sanitized)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?
        + "\n";
    if paths::is_symlink(target) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to overwrite a symbolic link settings file",
        ));
    }
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        paths::ensure_safe_dir(parent)?;
    }
    let dir = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(json.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `agent_locations` round-trips; an empty list is not written (older files and
    /// fixtures stay byte-identical). SYNTHETIC paths.
    #[test]
    fn agent_locations_round_trip_and_empty_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut settings = AppSettings::default();
        save_settings(&settings, Some(&path)).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("agent_locations"), "{text}");

        settings.agent_locations.entries.insert(
            "gemini-cli".into(),
            vec![AgentLocationEntry {
                path: "/srv/synthetic/gemini-tmp".into(),
                role: Role::DataRoot,
            }],
        );
        save_settings(&settings, Some(&path)).unwrap();
        let loaded = load_settings(Some(&path));
        assert_eq!(loaded.agent_locations, settings.agent_locations);
        assert!(loaded.extra.is_empty(), "{:?}", loaded.extra);
    }

    /// Hand-edited entries with an unknown role, a missing path, a bare string or a
    /// non-list value are dropped and counted per adapter key; every other entry and every
    /// other setting is kept (no fallback to defaults). SYNTHETIC values.
    #[test]
    fn malformed_agent_locations_are_dropped_and_counted() {
        let text = r#"{
            "compact": true,
            "agent_locations": {
                "opencode": [
                    {"path": "/srv/synthetic/oc", "role": "data_root"},
                    {"path": "/srv/synthetic/x", "role": "root_of_all"},
                    {"role": "data_root"},
                    {"path": "/srv/synthetic/y", "role": "data_root", "extra": 1},
                    "/srv/synthetic/z"
                ],
                "cursor": {"path": "/srv/synthetic/c", "role": "editor_user_root"}
            }
        }"#;
        let parsed = parse_settings_resilient(text);
        assert!(parsed.compact);
        // Unknown extra fields are tolerated (newer versions) and not written back.
        assert_eq!(
            parsed.agent_locations.entries["opencode"],
            vec![
                AgentLocationEntry {
                    path: "/srv/synthetic/oc".into(),
                    role: Role::DataRoot
                },
                AgentLocationEntry {
                    path: "/srv/synthetic/y".into(),
                    role: Role::DataRoot
                }
            ]
        );
        assert_eq!(parsed.agent_locations.malformed["opencode"], 3);
        assert_eq!(parsed.agent_locations.malformed["cursor"], 1);
        assert!(!parsed.agent_locations.entries.contains_key("cursor"));

        // Not an object at all: counted under "", the rest of the file survives.
        let parsed = parse_settings_resilient(r#"{"compact": true, "agent_locations": [1]}"#);
        assert!(parsed.compact);
        assert!(parsed.agent_locations.is_empty());
        assert_eq!(parsed.agent_locations.malformed[""], 1);
        // Also on the per-field fallback path (another field is broken).
        let parsed = parse_settings_resilient(
            r#"{"timeline": "yes", "agent_locations": {"hermes": [{"path": "/srv/h", "role": "agent_root"}]}}"#,
        );
        assert_eq!(parsed.agent_locations.entries["hermes"].len(), 1);
        assert!(!parsed.extra.contains_key("agent_locations"));
    }

    /// A loaded `agent_locations` value is written back verbatim — malformed
    /// entries, unknown adapters, unknown fields, entries beyond any limit and a value for an
    /// adapter that is not a list all survive a save. Only `push`/`remove_path` change it, and
    /// they keep everything else. SYNTHETIC values.
    #[test]
    fn agent_locations_are_written_back_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let raw = serde_json::json!({
            "aider": [
                {"path": "/srv/synthetic/bad0.txt", "role": "analytics_file"},
                {"path": "/srv/synthetic/ok.jsonl", "role": "analytics_file", "future": 1},
                {"role": "analytics_file"},
                "/srv/synthetic/bare-string"
            ],
            "cursor": {"path": "/srv/synthetic/c", "role": "editor_user_root"},
            "CANARY_UNKNOWN": [{"path": "/srv/synthetic/u", "role": "data_root"}],
            "opencode": (0..12)
                .map(|i| serde_json::json!({"path": format!("/srv/synthetic/oc-{i}"), "role": "data_root"}))
                .collect::<Vec<_>>()
        });
        let text = serde_json::json!({"compact": true, "agent_locations": raw}).to_string();
        fs::write(&path, text).unwrap();
        let loaded = load_settings(Some(&path));
        assert_eq!(loaded.agent_locations.entries["aider"].len(), 2);
        assert_eq!(loaded.agent_locations.malformed["aider"], 2);
        assert_eq!(loaded.agent_locations.malformed["cursor"], 1);
        save_settings(&loaded, Some(&path)).unwrap();
        let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["agent_locations"], raw, "verbatim round trip");
        assert_eq!(written["compact"], Value::Bool(true));

        // Add: appended, everything else verbatim.
        let mut locations = load_settings(Some(&path)).agent_locations;
        locations
            .push(
                "aider",
                AgentLocationEntry {
                    path: "/srv/synthetic/new.jsonl".into(),
                    role: Role::AnalyticsFile,
                },
            )
            .unwrap();
        let value = locations.to_value();
        assert_eq!(value["aider"].as_array().unwrap().len(), 5);
        assert_eq!(value["aider"][3], raw["aider"][3]);
        assert_eq!(value["cursor"], raw["cursor"]);
        assert_eq!(value["opencode"], raw["opencode"]);
        assert_eq!(locations.entries["aider"].len(), 3);
        // A hand-edited value that is not a list is never overwritten by an add.
        let before = locations.clone();
        assert_eq!(
            locations.push(
                "cursor",
                AgentLocationEntry {
                    path: "/srv/synthetic/c2".into(),
                    role: Role::EditorUserRoot,
                },
            ),
            Err(REASON_LOCATIONS_NOT_EDITABLE)
        );
        assert_eq!(locations, before);

        // Remove: only the entries with exactly this path.
        assert_eq!(locations.remove_path("aider", "/srv/synthetic/bad0.txt"), 1);
        assert_eq!(locations.remove_path("aider", "/srv/synthetic/none"), 0);
        let value = locations.to_value();
        assert_eq!(value["aider"].as_array().unwrap().len(), 4);
        assert_eq!(value["aider"][1], raw["aider"][2], "malformed entry kept");
        assert_eq!(value["CANARY_UNKNOWN"], raw["CANARY_UNKNOWN"]);

        // A value that is not an object at all is kept as well.
        fs::write(&path, r#"{"agent_locations": [1, "x"]}"#).unwrap();
        let loaded = load_settings(Some(&path));
        assert!(loaded.agent_locations.is_empty());
        save_settings(&loaded, Some(&path)).unwrap();
        let written: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["agent_locations"], serde_json::json!([1, "x"]));

        // Removing the last entry drops the key; an empty object is not written.
        let mut one = AgentLocations::from_value(serde_json::json!({
            "hermes": [{"path": "/srv/synthetic/h", "role": "agent_root"}]
        }));
        assert_eq!(one.remove_path("hermes", "/srv/synthetic/h"), 1);
        assert!(one.nothing_to_write());
    }
}
