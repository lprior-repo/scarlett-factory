use crate::view::num::{floor_to_usize, usize_to_f64};

pub(super) const WIDTH: f64 = 640.0;
pub(super) const HEIGHT: f64 = 320.0;
const LEFT: f64 = 56.0;
const RIGHT: f64 = 16.0;
const TOP: f64 = 16.0;
const BOTTOM: f64 = 40.0;
const MAX_TICKS: usize = 12;
const MAX_X_LABELS: usize = 12;
const LIMIT: f64 = 1.0e300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChartKind {
    Line,
    Bar,
    StackedBar,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SeriesKind {
    Counts(Vec<u64>),
    Numbers(Vec<f64>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ChartSeries {
    name: String,
    kind: SeriesKind,
}

impl ChartSeries {
    pub(crate) fn from_u64(name: String, values: Vec<u64>) -> Self {
        Self {
            name,
            kind: SeriesKind::Counts(values),
        }
    }
}

#[cfg(test)]
impl ChartSeries {
    fn from_f64(name: String, values: Vec<f64>) -> Self {
        Self {
            name,
            kind: SeriesKind::Numbers(values),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Series<'a> {
    pub(super) name: &'a str,
    pub(super) values: Vec<Option<f64>>,
    pub(super) exact: Option<Vec<Option<u64>>>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ChartData<'a> {
    pub(super) categories: &'a [String],
    pub(super) series: Vec<Series<'a>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ChartError {
    LengthMismatch {
        series: usize,
        expected: usize,
        found: usize,
    },
    NonFinite {
        series: usize,
        index: usize,
    },
}

impl ChartError {
    pub(super) fn message(&self) -> String {
        match self {
            Self::LengthMismatch {
                series,
                expected,
                found,
            } => format!("Series {series} has {found} values for {expected} categories."),
            Self::NonFinite { series, index } => {
                format!("Series {series} value {index} is not finite.")
            }
        }
    }
}

fn plottable(value: f64) -> Option<f64> {
    (value.is_finite() && value.abs() <= LIMIT).then_some(value)
}

impl<'a> ChartData<'a> {
    pub(super) fn new(
        categories: &'a [String],
        series: &'a [ChartSeries],
    ) -> Result<Self, ChartError> {
        let built = series
            .iter()
            .enumerate()
            .map(|(s, input)| {
                let (values, exact) = match &input.kind {
                    SeriesKind::Counts(counts) => {
                        if counts.len() != categories.len() {
                            return Err(ChartError::LengthMismatch {
                                series: s,
                                expected: categories.len(),
                                found: counts.len(),
                            });
                        }
                        (
                            counts.iter().map(|v| plottable(*v as f64)).collect(),
                            Some(counts.iter().map(|v| Some(*v)).collect()),
                        )
                    }
                    SeriesKind::Numbers(numbers) => {
                        if numbers.len() != categories.len() {
                            return Err(ChartError::LengthMismatch {
                                series: s,
                                expected: categories.len(),
                                found: numbers.len(),
                            });
                        }
                        for (i, v) in numbers.iter().enumerate() {
                            if !v.is_finite() {
                                return Err(ChartError::NonFinite {
                                    series: s,
                                    index: i,
                                });
                            }
                        }
                        (numbers.iter().map(|v| plottable(*v)).collect(), None)
                    }
                };
                Ok(Series {
                    name: input.name.as_str(),
                    values,
                    exact,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            categories,
            series: built,
        })
    }

    pub(super) fn plotted_values(&self) -> usize {
        self.series
            .iter()
            .flat_map(|series| series.values.iter())
            .filter(|value| value.is_some())
            .count()
    }
}

pub(super) fn cell_text(series: &Series<'_>, index: usize) -> String {
    series
        .exact
        .as_ref()
        .and_then(|e| e.get(index).copied().flatten())
        .map_or_else(
            || {
                series
                    .values
                    .get(index)
                    .copied()
                    .flatten()
                    .map_or_else(|| String::from("—"), format_value)
            },
            format_exact_u64,
        )
}

pub(super) fn format_exact_u64(value: u64) -> String {
    format!("{value}")
}

pub(super) fn format_value(value: f64) -> String {
    if !value.is_finite() {
        return String::from("—");
    }
    if value == 0.0 {
        return String::from("0");
    }
    if value.fract() == 0.0 && value.abs() < 1.0e15 {
        return format!("{value:.0}");
    }
    let text = format!("{value:.3}");
    String::from(text.trim_end_matches('0').trim_end_matches('.'))
}

pub(super) fn nice_step(raw: f64) -> f64 {
    let magnitude = 10.0_f64.powf(raw.log10().floor());
    let fraction = raw / magnitude;
    let nice = if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * magnitude
}

pub(super) fn nice_ticks(min: f64, max: f64) -> Vec<f64> {
    let (low, high) = if min < max {
        (min, max)
    } else {
        (min - 1.0, min + 1.0)
    };
    let raw = (high - low) / usize_to_f64(MAX_TICKS / 2);
    let step = nice_step(raw);
    if !step.is_finite() || step <= 0.0 {
        return vec![low, high];
    }
    let first = (low / step).floor();
    let last = (high / step).ceil();
    let count = floor_to_usize(last - first)
        .saturating_add(1)
        .min(MAX_TICKS);
    (0..count)
        .map(|index| (first + usize_to_f64(index)) * step)
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Tick {
    pub(super) label: String,
    pub(super) position: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Mark {
    Segment {
        series: usize,
        points: Vec<(f64, f64)>,
    },
    Dot {
        series: usize,
        x: f64,
        y: f64,
        title: String,
    },
    Bar {
        series: usize,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        title: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Plot {
    pub(super) y_ticks: Vec<Tick>,
    pub(super) x_ticks: Vec<Tick>,
    pub(super) marks: Vec<Mark>,
    pub(super) left: f64,
    pub(super) right: f64,
    pub(super) zero_y: f64,
    pub(super) all_zero: bool,
}

struct Frame {
    low: f64,
    high: f64,
}

impl Frame {
    fn y(&self, value: f64) -> f64 {
        let span = self.high - self.low;
        let ratio = if span > 0.0 {
            (value - self.low) / span
        } else {
            0.0
        };
        (HEIGHT - BOTTOM) - ratio * (HEIGHT - BOTTOM - TOP)
    }
}

fn stack_totals(data: &ChartData<'_>, index: usize) -> (f64, f64) {
    data.series
        .iter()
        .filter_map(|series| series.values.get(index).copied().flatten())
        .fold((0.0, 0.0), |(negative, positive), value| {
            if value < 0.0 {
                (negative + value, positive)
            } else {
                (negative, positive + value)
            }
        })
}

fn domain(kind: ChartKind, data: &ChartData<'_>) -> (f64, f64) {
    let values = data
        .series
        .iter()
        .flat_map(|series| series.values.iter().copied().flatten());
    let (mut low, mut high) = values
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), value| {
            (low.min(value), high.max(value))
        });
    if kind == ChartKind::StackedBar {
        for index in 0..data.categories.len() {
            let (negative, positive) = stack_totals(data, index);
            low = low.min(negative);
            high = high.max(positive);
        }
    }
    if kind != ChartKind::Line {
        low = low.min(0.0);
        high = high.max(0.0);
    }
    if low.is_finite() && high.is_finite() {
        (low, high)
    } else {
        (0.0, 1.0)
    }
}

fn mark_title(series_data: &Series<'_>, index: usize, category: &str, value: f64) -> String {
    series_data
        .exact
        .as_ref()
        .and_then(|exact| exact.get(index).copied().flatten())
        .map_or_else(
            || format!("{category}, {}: {}", series_data.name, format_value(value)),
            |exact| {
                format!(
                    "{category}, {}: {}",
                    series_data.name,
                    format_exact_u64(exact)
                )
            },
        )
}

pub(super) fn plot(kind: ChartKind, data: &ChartData<'_>) -> Plot {
    let (low, high) = domain(kind, data);
    let ticks = nice_ticks(low, high);
    let frame = Frame {
        low: ticks.first().copied().map_or(low, |tick| tick.min(low)),
        high: ticks.last().copied().map_or(high, |tick| tick.max(high)),
    };
    let y_ticks = ticks
        .iter()
        .map(|tick| Tick {
            label: format_value(*tick),
            position: frame.y(*tick),
        })
        .collect();
    let count = data.categories.len();
    let band = (WIDTH - LEFT - RIGHT) / usize_to_f64(count.max(1));
    let label_step = count.div_ceil(MAX_X_LABELS).max(1);
    let x_ticks = data
        .categories
        .iter()
        .enumerate()
        .step_by(label_step)
        .map(|(index, name)| Tick {
            label: String::from(name.as_str()),
            position: LEFT + band * (usize_to_f64(index) + 0.5),
        })
        .collect();
    let marks = match kind {
        ChartKind::Line => line_marks(data, &frame, band),
        ChartKind::Bar => bar_marks(data, &frame, band),
        ChartKind::StackedBar => stacked_marks(data, &frame, band),
    };
    let all_zero = data.plotted_values() > 0
        && data
            .series
            .iter()
            .flat_map(|s| s.values.iter().copied().flatten())
            .all(|v| v == 0.0);
    Plot {
        y_ticks,
        x_ticks,
        marks,
        left: LEFT,
        right: WIDTH - RIGHT,
        zero_y: frame.y(0.0_f64.clamp(frame.low, frame.high)),
        all_zero,
    }
}

fn line_marks(data: &ChartData<'_>, frame: &Frame, band: f64) -> Vec<Mark> {
    let mut marks = Vec::new();
    for (series_index, series) in data.series.iter().enumerate() {
        let mut run: Vec<(f64, f64)> = Vec::new();
        for (index, (value, category)) in
            series.values.iter().zip(data.categories.iter()).enumerate()
        {
            match value {
                Some(value) => {
                    let point = (LEFT + band * (usize_to_f64(index) + 0.5), frame.y(*value));
                    run.push(point);
                    marks.push(Mark::Dot {
                        series: series_index,
                        x: point.0,
                        y: point.1,
                        title: mark_title(series, index, category, *value),
                    });
                }
                None => flush_run(&mut marks, &mut run, series_index),
            }
        }
        flush_run(&mut marks, &mut run, series_index);
    }
    marks
}

fn flush_run(marks: &mut Vec<Mark>, run: &mut Vec<(f64, f64)>, series: usize) {
    let points = std::mem::take(run);
    if points.len() > 1 {
        marks.push(Mark::Segment { series, points });
    }
}

fn bar_marks(data: &ChartData<'_>, frame: &Frame, band: f64) -> Vec<Mark> {
    let group = usize_to_f64(data.series.len().max(1));
    let width = band * 0.8 / group;
    let zero = frame.y(0.0);
    let mut marks = Vec::new();
    for (series_index, series) in data.series.iter().enumerate() {
        for (index, (value, category)) in
            series.values.iter().zip(data.categories.iter()).enumerate()
        {
            let Some(value) = value else { continue };
            let x = LEFT + band * (usize_to_f64(index) + 0.1) + width * usize_to_f64(series_index);
            let title = mark_title(series, index, category, *value);
            marks.push(bar(series_index, x, width, zero, frame.y(*value), title));
        }
    }
    marks
}

fn stacked_marks(data: &ChartData<'_>, frame: &Frame, band: f64) -> Vec<Mark> {
    let width = band * 0.6;
    let mut marks = Vec::new();
    for (index, category) in data.categories.iter().enumerate() {
        let x = LEFT + band * (usize_to_f64(index) + 0.2);
        let mut positive = 0.0;
        let mut negative = 0.0;
        for (series_index, series) in data.series.iter().enumerate() {
            let Some(value) = series.values.get(index).copied().flatten() else {
                continue;
            };
            let (from, to) = if value < 0.0 {
                let from = negative;
                negative += value;
                (from, negative)
            } else {
                let from = positive;
                positive += value;
                (from, positive)
            };
            marks.push(bar(
                series_index,
                x,
                width,
                frame.y(from),
                frame.y(to),
                mark_title(series, index, category, value),
            ));
        }
    }
    marks
}

fn bar(series: usize, x: f64, width: f64, from_y: f64, to_y: f64, title: String) -> Mark {
    Mark::Bar {
        series,
        x,
        y: from_y.min(to_y),
        width,
        height: (from_y - to_y).abs(),
        title,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(name: &str, values: &[f64]) -> ChartSeries {
        ChartSeries::from_f64(String::from(name), values.to_vec())
    }

    fn exact_series(name: &str, values: &[u64]) -> ChartSeries {
        ChartSeries::from_u64(String::from(name), values.to_vec())
    }

    fn ok_data(
        categories: &[&str],
        inputs: &[ChartSeries],
    ) -> Result<ChartData<'static>, ChartError> {
        let names: &'static [String] = Box::leak(
            categories
                .iter()
                .map(|item| String::from(*item))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        let inputs: &'static [ChartSeries] = Box::leak(inputs.to_vec().into_boxed_slice());
        let data = ChartData::new(names, inputs)?;
        Ok(data)
    }

    #[test]
    fn empty_data_has_no_plottable_values_and_no_marks() -> Result<(), ChartError> {
        let data = ok_data(&[], &[])?;
        assert_eq!(data.plotted_values(), 0);
        let plot = plot(ChartKind::Line, &data);
        assert!(plot.marks.is_empty());
        assert!(plot.y_ticks.len() >= 2);
        let data = ok_data(&["a", "b"], &[])?;
        assert_eq!(data.plotted_values(), 0);
        Ok(())
    }

    #[test]
    fn single_point_line_is_one_dot_centered_and_no_segment() -> Result<(), ChartError> {
        let data = ok_data(&["only"], &[series("s", &[5.0])])?;
        let plot = plot(ChartKind::Line, &data);
        assert_eq!(plot.marks.len(), 1);
        match plot.marks.first() {
            Some(Mark::Dot { x, y, .. }) => {
                assert!((*x - (LEFT + (WIDTH - LEFT - RIGHT) / 2.0)).abs() < 1e-9);
                assert!(y.is_finite());
            }
            other => panic!("expected one dot, got {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn non_finite_values_are_an_error() {
        let names: Vec<String> = vec!["a".into(), "b".into(), "c".into(), "d".into(), "e".into()];
        assert!(matches!(
            ChartData::new(
                &names,
                &[series("s", &[1.0, f64::NAN, 3.0, 4.0, f64::INFINITY])]
            ),
            Err(ChartError::NonFinite {
                series: 0,
                index: 1
            })
        ));
    }

    #[test]
    fn values_past_the_last_category_are_an_error() {
        let names: Vec<String> = vec!["a".into(), "b".into()];
        assert!(matches!(
            ChartData::new(&names, &[series("long", &[1.0, 2.0, 3.0, 4.0])]),
            Err(ChartError::LengthMismatch { .. })
        ));
    }

    #[test]
    fn bars_sit_on_the_zero_line_and_negative_bars_hang_below() -> Result<(), ChartError> {
        let data = ok_data(&["a", "b"], &[series("s", &[10.0, -5.0])])?;
        let plot = plot(ChartKind::Bar, &data);
        let bars: Vec<(f64, f64)> = plot
            .marks
            .iter()
            .filter_map(|mark| match mark {
                Mark::Bar { y, height, .. } => Some((*y, *height)),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 2);
        let (up_y, up_h) = bars[0];
        let (down_y, down_h) = bars[1];
        assert!((up_y + up_h - plot.zero_y).abs() < 1e-6);
        assert!((down_y - plot.zero_y).abs() < 1e-6);
        assert!(up_h > down_h);
        Ok(())
    }

    #[test]
    fn stacked_bars_accumulate_and_the_axis_covers_the_total() -> Result<(), ChartError> {
        let input = [
            series("x", &[3.0]),
            series("y", &[4.0]),
            series("z", &[-2.0]),
        ];
        let data = ok_data(&["a"], &input)?;
        let plot = plot(ChartKind::StackedBar, &data);
        let tops: Vec<f64> = plot
            .marks
            .iter()
            .filter_map(|mark| match mark {
                Mark::Bar { y, .. } => Some(*y),
                _ => None,
            })
            .collect();
        assert_eq!(tops.len(), 3);
        assert!(tops[1] < tops[0]);
        let top_tick = plot.y_ticks.last().map(|tick| tick.label.as_str());
        assert!(matches!(top_tick, Some("7" | "8" | "10")));
        Ok(())
    }

    #[test]
    fn all_zero_and_constant_data_still_get_a_usable_axis() -> Result<(), ChartError> {
        for values in [[0.0, 0.0], [5.0, 5.0]] {
            let data = ok_data(&["a", "b"], &[series("s", &values)])?;
            let plot = plot(ChartKind::Line, &data);
            assert!(plot.y_ticks.len() >= 2);
            assert!(plot.y_ticks.iter().all(|tick| tick.position.is_finite()));
        }
        Ok(())
    }

    #[test]
    fn ticks_are_round_numbers_and_bounded() {
        assert_eq!(nice_ticks(0.0, 100.0), [0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
        assert!(nice_ticks(0.0, 1.0e299).len() <= MAX_TICKS);
        assert_eq!(format_value(12.0), "12");
        assert_eq!(format_value(0.5), "0.5");
        assert_eq!(format_value(f64::NAN), "—");
        assert_eq!(format_value(1.0 / 3.0), "0.333");
    }

    #[test]
    fn many_categories_thin_the_axis_labels() -> Result<(), ChartError> {
        let names: Vec<String> = (0..100).map(|n: i32| n.to_string()).collect();
        let values: Vec<f64> = (0..100).map(f64::from).collect();
        let input = [series("s", &values)];
        let data = ChartData::new(&names, &input)?;
        assert!(plot(ChartKind::Line, &data).x_ticks.len() <= MAX_X_LABELS + 1);
        Ok(())
    }

    #[test]
    fn chart_error_message_is_visible() {
        assert_eq!(
            ChartError::LengthMismatch {
                series: 0,
                expected: 2,
                found: 1
            }
            .message(),
            "Series 0 has 1 values for 2 categories."
        );
        assert_eq!(
            ChartError::NonFinite {
                series: 1,
                index: 3
            }
            .message(),
            "Series 1 value 3 is not finite."
        );
    }

    #[test]
    fn exact_u64_prints_above_2_to_53_and_u32_max() {
        assert_eq!(format_exact_u64(9007199254740993), "9007199254740993");
        assert_eq!(format_exact_u64(u64::MAX), "18446744073709551615");
        assert_eq!(format_exact_u64(4294967296), "4294967296");
        assert_eq!(format_exact_u64(0), "0");
        assert_eq!(format_exact_u64(1), "1");
    }

    #[test]
    fn exact_u64_plot_mark_titles_and_table_cell_are_exact() -> Result<(), ChartError> {
        let data = ok_data(&["a"], &[exact_series("s", &[9007199254740993])])?;
        for kind in [ChartKind::Line, ChartKind::Bar, ChartKind::StackedBar] {
            let plot = plot(kind, &data);
            let title = match plot.marks.first() {
                Some(Mark::Dot { title, .. } | Mark::Bar { title, .. }) => title,
                other => panic!("expected one marked value, got {other:?}"),
            };
            assert_eq!(title, "a, s: 9007199254740993");
        }
        let series = &data.series[0];
        assert_eq!(cell_text(series, 0), "9007199254740993");
        Ok(())
    }

    #[test]
    fn all_zero_data_has_visible_baseline_and_keeps_table_data() -> Result<(), ChartError> {
        let data = ok_data(&["a", "b"], &[series("s", &[0.0, 0.0])])?;
        let plot = plot(ChartKind::Line, &data);
        assert!(plot.all_zero);
        assert!(plot.zero_y.is_finite());
        assert!(plot.zero_y > TOP);
        assert_eq!(data.plotted_values(), 2);
        Ok(())
    }

    #[test]
    fn length_mismatch_and_non_finite_are_errors() {
        let names: Vec<String> = vec!["a".into(), "b".into()];
        assert!(matches!(
            ChartData::new(&names, &[series("s", &[1.0])]),
            Err(ChartError::LengthMismatch { .. })
        ));
        assert!(matches!(
            ChartData::new(&names, &[series("s", &[1.0, f64::NAN])]),
            Err(ChartError::NonFinite {
                series: 0,
                index: 1
            })
        ));
    }

    #[test]
    fn one_and_500_categories_are_accepted_when_lengths_match() {
        let names1: Vec<String> = vec!["only".into()];
        assert!(ChartData::new(&names1, &[series("s", &[1.0])]).is_ok());
        let names500: Vec<String> = (0..500).map(|n| n.to_string()).collect();
        let values: Vec<f64> = (0..500).map(|n| n as f64).collect();
        assert!(ChartData::new(&names500, &[series("s", &values)]).is_ok());
    }

    #[test]
    fn negative_values_are_plottable() -> Result<(), ChartError> {
        let data = ok_data(&["a", "b"], &[series("s", &[-1.0, -2.0])])?;
        assert_eq!(data.plotted_values(), 2);
        Ok(())
    }
}
