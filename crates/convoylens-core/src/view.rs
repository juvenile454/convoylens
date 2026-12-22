//! Shared view/filter state used across Sessions list, facet counts, and Analytics.

use serde::{Deserialize, Serialize};

/// Sentinel value for `ViewState.project` representing sessions without a project.
pub const NO_PROJECT: &str = "";

/// Default window in hours when `Period::Custom` is selected without an explicit `custom_hours`.
pub const DEFAULT_CUSTOM_PERIOD_HOURS: u32 = 4;
/// Upper bound for user-entered custom period hours (365 days).
pub const MAX_CUSTOM_PERIOD_HOURS: u32 = 8_760;

/// Clamp custom period hours safely into `[1, MAX_CUSTOM_PERIOD_HOURS]`.
pub fn clamp_custom_hours(hours: u32) -> u32 {
    hours.clamp(1, MAX_CUSTOM_PERIOD_HOURS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    Live,
    #[serde(rename = "1h")]
    Hour1h,
    #[serde(rename = "24h")]
    #[default]
    Day24h,
    #[serde(rename = "7d")]
    Days7d,
    Custom,
    All,
}

impl Period {
    pub const ALL: [Period; 6] = [
        Period::Live,
        Period::Hour1h,
        Period::Day24h,
        Period::Days7d,
        Period::Custom,
        Period::All,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Period::Live => "live",
            Period::Hour1h => "1h",
            Period::Day24h => "24h",
            Period::Days7d => "7d",
            Period::Custom => "custom",
            Period::All => "all",
        }
    }

    pub fn window_seconds(&self) -> Option<f64> {
        self.window_seconds_with_custom(None)
    }

    pub fn window_seconds_with_custom(&self, custom_hours: Option<u32>) -> Option<f64> {
        match self {
            Period::Hour1h => Some(3_600.0),
            Period::Day24h => Some(86_400.0),
            Period::Days7d => Some(604_800.0),
            Period::Custom => {
                let hours = custom_hours
                    .map(clamp_custom_hours)
                    .unwrap_or(DEFAULT_CUSTOM_PERIOD_HOURS);
                Some(f64::from(hours) * 3_600.0)
            }
            Period::Live | Period::All => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    #[default]
    Source,
    Project,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewState {
    #[serde(default)]
    pub search: String,
    #[serde(default)]
    pub period: Period,
    /// User-entered rolling window in hours when `period == Period::Custom` (clamped to `1..=8760`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_hours: Option<u32>,
    #[serde(default = "default_source")]
    pub source: String,
    /// `None` = no project filter; `Some("")` (`NO_PROJECT`) = sessions without a project.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub group_by: GroupBy,
}

fn default_source() -> String {
    "all".to_string()
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            search: String::new(),
            period: Period::Day24h,
            custom_hours: None,
            source: default_source(),
            project: None,
            model: None,
            channel: None,
            group_by: GroupBy::Source,
        }
    }
}

impl ViewState {
    /// Active attribute filters `(facet, value)`; excludes period, search, and grouping.
    pub fn active_filters(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if self.source != "all" {
            out.push(("source", self.source.clone()));
        }
        if let Some(ref p) = self.project {
            out.push(("project", p.clone()));
        }
        if let Some(ref m) = self.model {
            out.push(("model", m.clone()));
        }
        if let Some(ref c) = self.channel {
            out.push(("channel", c.clone()));
        }
        out
    }

    /// Clear attribute filters while preserving period, search, and grouping.
    pub fn reset_filters(&mut self) {
        self.source = "all".to_string();
        self.project = None;
        self.model = None;
        self.channel = None;
    }
}
