mod model;

use dioxus::prelude::*;

use model::{ChartData, HEIGHT, Mark, Plot, WIDTH, format_value, plot};
pub(crate) use model::{ChartKind, ChartSeries};

const LABEL_CHARS: usize = 12;
const PALETTE: usize = 8;

fn points_attribute(points: &[(f64, f64)]) -> String {
    points
        .iter()
        .map(|(x, y)| format!("{x:.1},{y:.1}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn short_label(label: &str) -> String {
    let mut shortened: String = label.chars().take(LABEL_CHARS).collect();
    if label.chars().count() > LABEL_CHARS {
        shortened.push('…');
    }
    shortened
}

fn mark_node(mark: &Mark) -> Element {
    match mark {
        Mark::Segment { series, points } => rsx! {
            polyline {
                class: "view-chart-line view-chart-s{series % PALETTE}",
                points: points_attribute(points),
                fill: "none",
            }
        },
        Mark::Dot {
            series,
            x,
            y,
            title,
        } => rsx! {
            circle { class: "view-chart-dot view-chart-s{series % PALETTE}", cx: "{x}", cy: "{y}", r: "3.5",
                title { "{title}" }
            }
        },
        Mark::Bar {
            series,
            x,
            y,
            width,
            height,
            title,
        } => rsx! {
            rect {
                class: "view-chart-bar view-chart-s{series % PALETTE}",
                x: "{x}",
                y: "{y}",
                width: "{width}",
                height: "{height}",
                title { "{title}" }
            }
        },
    }
}

fn axes(plot: &Plot) -> Element {
    rsx! {
        for tick in plot.y_ticks.iter() {
            line { key: "y{tick.label}", class: "view-chart-grid", x1: "{plot.left}", x2: "{plot.right}", y1: "{tick.position}", y2: "{tick.position}" }
            text { class: "view-chart-axis", x: "{plot.left - 6.0}", y: "{tick.position + 4.0}", text_anchor: "end", "{tick.label}" }
        }
        line { class: "view-chart-zero", x1: "{plot.left}", x2: "{plot.right}", y1: "{plot.zero_y}", y2: "{plot.zero_y}" }
        for (index, tick) in plot.x_ticks.iter().enumerate() {
            text { key: "x{index}", class: "view-chart-axis", x: "{tick.position}", y: "{HEIGHT - 20.0}", text_anchor: "middle", "{short_label(&tick.label)}" }
        }
    }
}

fn data_table(label: &str, category_header: &str, data: &ChartData<'_>) -> Element {
    rsx! {
        div { class: "view-chart-table-wrap",
            table { class: "view-chart-table",
                caption { "{label}" }
                thead { tr {
                    th { scope: "col", "{category_header}" }
                    for series in data.series.iter() {
                        th { key: "{series.name}", scope: "col", "{series.name}" }
                    }
                } }
                tbody {
                    for (index, category) in data.categories.iter().enumerate() {
                        tr { key: "{index}",
                            th { scope: "row", "{category}" }
                            for (position, series) in data.series.iter().enumerate() {
                                td { key: "{position}",
                                    {series.values.get(index).copied().flatten().map_or_else(|| String::from("—"), format_value)}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn notices(data: &ChartData<'_>) -> Element {
    rsx! {
        if data.plotted_values() == 0 {
            p { class: "view-chart-notice muted", role: "status", "No data to chart." }
        }
        if data.not_plotted > 0 {
            p { class: "view-chart-notice muted", "{data.not_plotted} values are not finite numbers and are not plotted." }
        }
        if data.beyond_categories > 0 {
            p { class: "view-chart-notice muted", "{data.beyond_categories} values beyond the last category are ignored." }
        }
    }
}

fn legend(data: &ChartData<'_>) -> Element {
    rsx! {
        if data.series.len() > 1 {
            ul { class: "view-chart-legend",
                for (index, series) in data.series.iter().enumerate() {
                    li { key: "{index}",
                        span { class: "view-chart-swatch view-chart-s{index % PALETTE}", "aria-hidden": "true" }
                        "{series.name}"
                    }
                }
            }
        }
    }
}

#[component]
pub(crate) fn Chart(
    label: String,
    kind: ChartKind,
    categories: Vec<String>,
    series: Vec<ChartSeries>,
    category_header: String,
) -> Element {
    let data = ChartData::new(&categories, &series);
    let drawing = plot(kind, &data);
    let drawn = data.plotted_values() > 0;
    rsx! {
        figure { class: "view-chart",
            {notices(&data)}
            if drawn {
                svg {
                    class: "view-chart-svg",
                    role: "img",
                    "aria-label": "{label}. The same values are in the table below.",
                    view_box: "0 0 {WIDTH} {HEIGHT}",
                    {axes(&drawing)}
                    for (index, mark) in drawing.marks.iter().enumerate() {
                        g { key: "{index}", {mark_node(mark)} }
                    }
                }
                {legend(&data)}
            }
            if !categories.is_empty() {
                {data_table(&label, &category_header, &data)}
            }
        }
    }
}
