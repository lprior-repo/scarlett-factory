use dioxus::prelude::*;

use super::editor::{ResultView, numeric_column};
use super::ports::QueryResult;

pub fn display_cell(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(value) => value.clone(),
        serde_json::Value::Number(value) => value.to_string(),
        other => other.to_string(),
    }
}

#[component]
pub fn QueryResultView(
    result: QueryResult,
    view: ResultView,
    on_view: EventHandler<ResultView>,
) -> Element {
    let numeric = numeric_column(&result);
    rsx! {
        div { class: "query-result", "data-testid": "query-result",
            p { role: "status",
                "Elapsed: {result.elapsed:.3}s · Returned: {result.row_count} rows"
                if let Some(read) = result.rows_read { " · Read: {read} rows" }
                if let Some(bytes) = result.bytes_read { " ({bytes} bytes)" }
            }
            div { role: "group", aria_label: "Result view",
                button { r#type: "button", aria_pressed: view == ResultView::Chart, onclick: move |_| on_view.call(ResultView::Chart), "Chart" }
                button { r#type: "button", aria_pressed: view == ResultView::Table, onclick: move |_| on_view.call(ResultView::Table), "Table" }
            }
            if view == ResultView::Table || numeric.is_none() {
                if result.rows.is_empty() { p { "No rows returned" } }
                div { class: "query-result-scroll", tabindex: 0,
                    table {
                        thead { tr { for (index, column) in result.columns.iter().enumerate() { th { key: "{index}-{column}", "{column.to_uppercase()}" } } } }
                        tbody {
                            for (index, row) in result.rows.iter().enumerate() {
                                tr { key: "{index}", for (column, value) in row.iter().enumerate() { td { key: "{column}", "{display_cell(value)}" } } }
                            }
                        }
                    }
                }
                if view == ResultView::Chart && numeric.is_none() { p { "No numeric columns to chart" } }
            } else if let Some(column) = numeric {
                ResultChart { result: result.clone(), column }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartGeometry {
    pub width: f64,
    pub minimum: f64,
    pub maximum: f64,
    pub zero_y: f64,
}

impl ChartGeometry {
    pub fn new(result: &QueryResult, column: usize) -> Self {
        let values = result
            .rows
            .iter()
            .filter_map(|row| row.get(column)?.as_f64())
            .filter(|value| value.is_finite());
        let (minimum, maximum) = values.fold((0.0_f64, 0.0_f64), |(minimum, maximum), value| {
            (minimum.min(value), maximum.max(value))
        });
        let range = (maximum - minimum).max(1.0);
        let maximum = minimum + range;
        Self {
            width: 640.0_f64.max(result.rows.len() as f64 * 48.0 + 40.0),
            minimum,
            maximum,
            zero_y: 20.0 + maximum / range * 180.0,
        }
    }

    pub fn y(&self, value: f64) -> f64 {
        20.0 + (self.maximum - value) / (self.maximum - self.minimum) * 180.0
    }

    pub fn bar(&self, value: f64) -> (f64, f64) {
        if !value.is_finite() {
            return (self.zero_y, 0.0);
        }
        let y = self.y(value);
        (y.min(self.zero_y), (self.zero_y - y).abs())
    }

    pub fn ticks(&self) -> [ChartTick; 5] {
        std::array::from_fn(|index| {
            let fraction = index as f64 / 4.0;
            ChartTick {
                value: self.maximum - fraction * (self.maximum - self.minimum),
                y: 20.0 + fraction * 180.0,
            }
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChartTick {
    pub value: f64,
    pub y: f64,
}

#[component]
pub fn ResultChart(result: QueryResult, column: usize) -> Element {
    let geometry = ChartGeometry::new(&result, column);
    let column_name = result
        .columns
        .get(column)
        .cloned()
        .unwrap_or_else(|| "Value".to_owned());
    let view_box = format!("0 0 {} 250", geometry.width);
    let axis_label = column_name.replace('_', " ");
    let bars: Vec<(usize, String, f64, f64, f64, String)> = result
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let value = row.get(column).and_then(serde_json::Value::as_f64);
            let label = row
                .first()
                .map(display_cell)
                .unwrap_or_else(|| (index + 1).to_string());
            let (y, height) = value.map_or((geometry.zero_y, 0.0), |value| geometry.bar(value));
            let x = index as f64 * 48.0 + 48.0;
            let title = format!(
                "{label}: {}",
                value.map_or_else(|| "No data".to_owned(), format_chart_number)
            );
            (index, chart_label(&label), x, y, height, title)
        })
        .collect();
    rsx! {
        div { class: "insights-chart-scroll", tabindex: 0,
            svg { class: "insights-chart", role: "img", "aria-label": "Query result bar chart", view_box: "{view_box}", width: "{geometry.width}",
                for tick in geometry.ticks() {
                    g { key: "{tick.y}",
                        line { x1: 40, x2: geometry.width - 20.0, y1: "{tick.y}", y2: "{tick.y}", class: "insights-chart-tick" }
                        text { x: 35, y: "{tick.y}", text_anchor: "end", "{format_chart_number(tick.value)}" }
                    }
                }
                line { x1: 40, x2: geometry.width - 20.0, y1: "{geometry.zero_y}", y2: "{geometry.zero_y}", class: "insights-chart-zero" }
                for (index, label, x, y, height, title) in bars {
                    g { key: "{index}",
                        rect { x: "{x}", y: "{y}", width: 32, height: "{height}", class: "insights-chart-bar",
                            title { "{title}" }
                        }
                        text { x: "{x + 16.0}", y: 225, text_anchor: "middle", "{label}" }
                    }
                }
                text { x: "{geometry.width / 2.0}", y: 245, text_anchor: "middle", "{axis_label}" }
            }
        }
    }
}

fn format_chart_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    }
}

fn chart_label(value: &str) -> String {
    let mut chars = value.chars();
    let label = chars.by_ref().take(12).collect::<String>();
    if chars.next().is_some() {
        format!("{label}…")
    } else {
        label
    }
}
