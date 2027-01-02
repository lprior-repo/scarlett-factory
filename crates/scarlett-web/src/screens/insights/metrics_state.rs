use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::ports::{Interval, MetricFilters, TimestampFilter};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Period {
    #[default]
    #[serde(rename = "24h")]
    TwentyFourHours,
    #[serde(rename = "3d")]
    ThreeDays,
    #[serde(rename = "7d")]
    SevenDays,
    #[serde(rename = "14d")]
    FourteenDays,
    #[serde(rename = "30d")]
    ThirtyDays,
    #[serde(rename = "custom")]
    Custom,
}

impl Period {
    pub const ALL: [Self; 6] = [
        Self::TwentyFourHours,
        Self::ThreeDays,
        Self::SevenDays,
        Self::FourteenDays,
        Self::ThirtyDays,
        Self::Custom,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TwentyFourHours => "24h",
            Self::ThreeDays => "3d",
            Self::SevenDays => "7d",
            Self::FourteenDays => "14d",
            Self::ThirtyDays => "30d",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TwentyFourHours => "Last 24 hours",
            Self::ThreeDays => "Last 3 days",
            Self::SevenDays => "Last 7 days",
            Self::FourteenDays => "Last 14 days",
            Self::ThirtyDays => "Last 30 days",
            Self::Custom => "Custom range...",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|period| period.as_str() == value)
    }

    pub fn milliseconds(self) -> Option<i64> {
        match self {
            Self::TwentyFourHours => Some(24 * 60 * 60 * 1000),
            Self::ThreeDays => Some(3 * 24 * 60 * 60 * 1000),
            Self::SevenDays => Some(7 * 24 * 60 * 60 * 1000),
            Self::FourteenDays => Some(14 * 24 * 60 * 60 * 1000),
            Self::ThirtyDays => Some(30 * 24 * 60 * 60 * 1000),
            Self::Custom => None,
        }
    }

    pub fn interval(self) -> Interval {
        match self {
            Self::TwentyFourHours | Self::ThreeDays => Interval::OneHour,
            Self::SevenDays | Self::FourteenDays => Interval::OneHour,
            Self::ThirtyDays | Self::Custom => Interval::OneDay,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetricsUrlState {
    pub period: Period,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
    pub filters: BTreeMap<String, Vec<String>>,
}

impl MetricsUrlState {
    pub fn parse(query: &str) -> Self {
        let mut state = Self::default();
        for (key, value) in super::decode_query(query) {
            match key.as_str() {
                "period" => {
                    if let Some(period) = Period::parse(&value) {
                        state.period = period;
                    }
                }
                "dateFrom" => state.date_from = nonempty(value),
                "dateTo" => state.date_to = nonempty(value),
                _ => {
                    if let Some(field) =
                        key.strip_prefix("filter").filter(|field| !field.is_empty())
                    {
                        state
                            .filters
                            .entry(field.to_owned())
                            .or_default()
                            .push(value);
                    }
                }
            }
        }
        if state.period != Period::Custom {
            state.date_from = None;
            state.date_to = None;
        }
        state
    }

    pub fn to_query(&self) -> String {
        let mut fields = Vec::new();
        if self.period != Period::default() {
            fields.push(("period".to_owned(), self.period.as_str().to_owned()));
        }
        if self.period == Period::Custom {
            if let Some(value) = &self.date_from {
                fields.push(("dateFrom".to_owned(), value.clone()));
            }
            if let Some(value) = &self.date_to {
                fields.push(("dateTo".to_owned(), value.clone()));
            }
        }
        for (key, values) in &self.filters {
            for value in values {
                fields.push((format!("filter{key}"), value.clone()));
            }
        }
        fields
            .iter()
            .map(|(key, value)| format!("{}={}", super::encode(key), super::encode(value)))
            .collect::<Vec<_>>()
            .join("&")
    }

    pub fn has_filters(&self) -> bool {
        !self.filters.is_empty()
    }

    pub fn clear_filters(&mut self) {
        self.filters.clear();
    }

    pub fn validation(&self) -> Option<&'static str> {
        if self.filters.keys().any(|key| !supported_filter(key)) {
            return Some("One or more metric filters are not supported");
        }
        if self.period != Period::Custom {
            return None;
        }
        if self.date_from.is_none() && self.date_to.is_none() {
            return Some("Choose a start or end date for the custom range");
        }
        if self
            .date_from
            .as_deref()
            .is_some_and(|value| parse_datetime(value).is_none())
            || self
                .date_to
                .as_deref()
                .is_some_and(|value| parse_datetime(value).is_none())
        {
            return Some("Enter valid custom range dates");
        }
        let from = self.date_from.as_deref().and_then(parse_datetime);
        let to = self.date_to.as_deref().and_then(parse_datetime);
        (matches!((from, to), (Some(from), Some(to)) if from >= to))
            .then_some("The start date must be before the end date")
    }

    pub fn timestamp(&self, anchor_ms: i64) -> TimestampFilter {
        let start = self
            .date_from
            .as_deref()
            .and_then(parse_datetime)
            .unwrap_or_else(|| {
                anchor_ms - self.period.milliseconds().unwrap_or(24 * 60 * 60 * 1000)
            });
        let end = self
            .date_to
            .as_deref()
            .and_then(parse_datetime)
            .unwrap_or(anchor_ms);
        TimestampFilter {
            start,
            end,
            end_exclusive: Some(true),
        }
    }

    pub fn api_filters(&self, anchor_ms: i64) -> MetricFilters {
        let mut filters = MetricFilters {
            timestamp: Some(self.timestamp(anchor_ms)),
            ..MetricFilters::default()
        };
        for (key, values) in &self.filters {
            let value = values.first().cloned();
            match key.as_str() {
                "RootEntityType" => filters.root_entity_type = value,
                "RootEntityName" => filters.root_entity_name = value,
                "EntityType" => filters.entity_type = value,
                "EntityName" => filters.entity_name = value,
                "ServiceName" => filters.service_name = value,
                "ThreadId" => filters.thread_id = value,
                "ResourceId" => filters.resource_id = value,
                "UserId" => filters.user_id = value,
                "OrganizationId" => filters.organization_id = value,
                "RunId" => filters.run_id = value,
                "SessionId" => filters.session_id = value,
                "RequestId" => filters.request_id = value,
                "Environment" => filters.environment = value,
                "Provider" => filters.provider = value,
                "Model" => filters.model = value,
                "Tags" => filters.tags = values.clone(),
                _ => {}
            }
        }
        filters
    }

    pub fn storage_key(&self, project_id: &str) -> String {
        format!("scarlett.metrics.filters.{}", super::encode(project_id))
    }
}

pub fn supported_filter(key: &str) -> bool {
    matches!(
        key,
        "RootEntityType"
            | "RootEntityName"
            | "EntityType"
            | "EntityName"
            | "ServiceName"
            | "ThreadId"
            | "ResourceId"
            | "UserId"
            | "OrganizationId"
            | "RunId"
            | "SessionId"
            | "RequestId"
            | "Environment"
            | "Provider"
            | "Model"
            | "Tags"
    )
}

fn nonempty(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

pub fn parse_datetime(value: &str) -> Option<i64> {
    if let Ok(milliseconds) = value.parse::<i64>() {
        return Some(milliseconds);
    }
    let (date, time) = value.split_once(['T', ' '])?;
    let mut parts = date.split('-');
    let year = parts.next()?.parse::<i64>().ok()?;
    let month = parts.next()?.parse::<i64>().ok()?;
    let day = parts.next()?.parse::<i64>().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, zone) = time
        .split_once(['Z', '+', '-'])
        .map_or((time, ""), |(clock, zone)| (clock, zone));
    let mut parts = clock.split(':');
    let hour = parts.next()?.parse::<i64>().ok()?;
    let minute = parts.next().unwrap_or("0").parse::<i64>().ok()?;
    let second = parts
        .next()
        .unwrap_or("0")
        .split('.')
        .next()?
        .parse::<i64>()
        .ok()?;
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    let offset = if zone.is_empty() || zone == "Z" {
        0
    } else {
        let sign = if value.contains('+') { 1 } else { -1 };
        let mut parts = zone.split(':');
        let hours = parts.next()?.parse::<i64>().ok()?;
        let minutes = parts.next().unwrap_or("0").parse::<i64>().ok()?;
        sign * (hours * 60 + minutes) * 60_000
    };
    Some(((days * 24 + hour) * 60 * 60 + minute * 60 + second) * 1000 - offset)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let month_days = [
        31,
        if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) {
            29
        } else {
            28
        },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day > month_days[(month - 1) as usize] {
        return None;
    }
    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146097 + day_of_era - 719468)
}

pub fn rehydrate(url: &MetricsUrlState, stored: Option<&str>, project_id: &str) -> MetricsUrlState {
    if url.has_filters() {
        return url.clone();
    }
    let Some(stored) = stored else {
        return url.clone();
    };
    let Ok(saved) = serde_json::from_str::<StoredFilters>(stored) else {
        return url.clone();
    };
    if saved.project_id != project_id {
        return url.clone();
    }
    let mut restored = url.clone();
    restored.filters = saved.filters;
    restored
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredFilters {
    project_id: String,
    filters: BTreeMap<String, Vec<String>>,
}

pub fn storage_value(project_id: &str, state: &MetricsUrlState) -> String {
    serde_json::to_string(&StoredFilters {
        project_id: project_id.to_owned(),
        filters: state.filters.clone(),
    })
    .unwrap_or_else(|_| "{}".to_owned())
}

pub fn format_count(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    if value.abs() >= 1_000_000.0 {
        format!("{:.1}M", value / 1_000_000.0)
    } else if value.abs() >= 1_000.0 {
        format!("{:.1}k", value / 1_000.0)
    } else if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

pub fn token_total(series: &[super::ports::MetricSeries]) -> f64 {
    series
        .iter()
        .flat_map(|series| &series.points)
        .filter_map(|point| point.value)
        .sum()
}

pub fn token_cost(series: &[super::ports::MetricSeries]) -> Option<f64> {
    let mut known = false;
    let total = series
        .iter()
        .flat_map(|series| &series.points)
        .fold(0.0, |total, point| {
            if let Some(cost) = point.estimated_cost {
                known = true;
                total + cost
            } else {
                total
            }
        });
    known.then_some(total)
}

pub fn latency_p95(response: &super::ports::PercentilesResponse) -> Option<f64> {
    let points = &response
        .series
        .iter()
        .find(|series| series.percentile == 0.95)?
        .points;
    let values = points
        .iter()
        .filter_map(|point| point.value)
        .collect::<Vec<_>>();
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

pub const TOKEN_METRICS: [(&str, &str); 3] = [
    ("Input", "scarlett_model_total_input_tokens"),
    ("Cache read", "scarlett_model_input_cache_read_tokens"),
    ("Output", "scarlett_model_total_output_tokens"),
];

pub const AGENT_DURATION_METRIC: &str = "scarlett_agent_duration_ms";
pub const WORKFLOW_DURATION_METRIC: &str = "scarlett_workflow_duration_ms";
pub const TOOL_DURATION_METRIC: &str = "scarlett_tool_duration_ms";
