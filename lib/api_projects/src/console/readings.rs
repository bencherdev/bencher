//! The values that lines draw, read within a budget.

use std::{collections::BTreeSet, convert::Infallible};

use bencher_json::{DateTime, MetricName, ReportBenchmarkUuid, project::report::Iteration};
use bencher_schema::{
    context::DbConnection,
    model::{
        project::{
            branch::head::HeadId,
            measure::MeasureId,
            report::ReportId,
            threshold::{ThresholdId, model::ModelId},
            variant::VariantId,
        },
        spec::SpecId,
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, NullableExpressionMethods as _, QueryDsl as _,
    RunQueryDsl as _, connection::DefaultLoadingMode,
};

use super::{AlertRow, Limits, alert_json, formula::LineValue, perf::PointCheck};
use crate::{
    budget::{Budget, Part, share, whole_points, within},
    search::{
        Lookup, ReportWindow, Search, Sought, Way, heads_of_report, metrics_of_result, read_newest,
        results_of_search, to_i64,
    },
};

/// One value of a line, once for each threshold that checked it.
#[derive(Clone, Copy)]
pub(super) struct Reading {
    pub report: ReportId,
    pub end_time: DateTime,
    pub iteration: Iteration,
    pub value: f64,
    pub check: Option<PointCheck>,
}

/// Readings by the position of their line, and whether the budget left older ones out.
#[derive(Default)]
pub(super) struct Readings {
    pub rows: Vec<(usize, Reading)>,
    pub cut: bool,
}

/// The checks of some readings, each the threshold that the reading's line follows and the one that
/// made it.
pub(super) fn followed_and_checked<F: Fn(usize) -> Option<ThresholdId>>(
    readings: &[(usize, Reading)],
    followed: F,
) -> impl Iterator<Item = (ThresholdId, ThresholdId)> {
    readings
        .iter()
        .filter_map(move |(line, reading)| followed(*line).zip(reading.check))
        .map(|(followed, check)| (followed, check.threshold_id))
}

/// A point by age, the newest last: a report is newer than another when it ended later.
type PointAge = (i64, ReportId, u32);

impl Reading {
    fn age(&self) -> PointAge {
        (self.end_time.timestamp(), self.report, self.iteration.0)
    }
}

/// A line to read by itself.
pub(super) struct LineRead {
    /// The reports on its testbed.
    pub window: ReportWindow,
    pub head_id: HeadId,
    /// The spec its reports ran on, or any.
    pub spec_id: Option<SpecId>,
    pub variant_id: VariantId,
    pub value: LineValue,
}

type LineReadRow = (
    (ReportId, DateTime, Iteration, ReportBenchmarkUuid),
    (MeasureId, MetricName, f64),
    Option<BoundaryRow>,
    Option<AlertRow>,
);

/// What one threshold computed for one value.
pub(super) type BoundaryRow = (ThresholdId, ModelId, Option<f64>, Option<f64>, Option<f64>);

pub(super) fn point_check(boundary: BoundaryRow, alert: Option<AlertRow>) -> PointCheck {
    let (threshold_id, model_id, baseline, lower_limit, upper_limit) = boundary;
    PointCheck {
        threshold_id,
        model_id,
        limits: Limits {
            baseline,
            lower_limit,
            upper_limit,
        },
        alert: alert_json(alert),
    }
}

/// The newest readings of each plot's lines, for `plots` plots that are over the budget together. A
/// line comes with its plot and its position among the lines of it.
pub(super) fn newest_of_each(
    conn: &mut DbConnection,
    plots: usize,
    lines: Vec<((usize, usize), LineRead)>,
    budget: Budget,
) -> diesel::QueryResult<Vec<Readings>> {
    let (places, lines): (Vec<_>, Vec<_>) = lines.into_iter().unzip();
    let reads = lines
        .into_iter()
        .map(|line| {
            let lookup = Lookup {
                window: line.window.clone(),
                head_ids: vec![line.head_id],
                sought: Sought::Variants(vec![line.variant_id]),
            };
            (lookup, line)
        })
        .collect::<Vec<_>>();
    let newest = read_newest(
        conn,
        &reads,
        budget.reports,
        budget.rows,
        |conn, (_, line), search, limit| line.points(conn, search, limit),
    )?;
    let mut readings = Vec::new();
    readings.resize_with(plots, Readings::default);
    for ((plot, position), (newest, cut)) in places.into_iter().zip(newest) {
        if let Some(readings) = readings.get_mut(plot) {
            readings.cut |= cut;
            readings
                .rows
                .extend(newest.into_iter().map(|reading| (position, reading)));
        }
    }
    Ok(readings)
}

impl LineRead {
    /// The line's points whose rows fit in `limit`, each whole: with every threshold that checked it,
    /// and calculated from all that its report has of what the line reads.
    fn points(
        &self,
        conn: &mut DbConnection,
        search: &Search,
        limit: usize,
    ) -> diesel::QueryResult<Part<Vec<Reading>>> {
        let Self {
            window: _,
            head_id,
            spec_id,
            variant_id,
            value,
        } = self;
        let mut query = schema::report::table
            .inner_join(schema::head_version::table.on(heads_of_report()))
            .inner_join(schema::report_benchmark::table.on(results_of_search()))
            .inner_join(schema::metric::table.on(metrics_of_result()))
            .left_join(
                schema::boundary::table.on(schema::boundary::metric_id.eq(schema::metric::id)),
            )
            .left_join(schema::alert::table.on(schema::alert::boundary_id.eq(schema::boundary::id)))
            .filter(search.holds())
            .filter(schema::head_version::head_id.eq(head_id))
            .filter(schema::report_benchmark::variant_id.eq(variant_id))
            .limit(to_i64(limit).saturating_add(1))
            .select((
                (
                    schema::report::id,
                    schema::report::end_time,
                    schema::report_benchmark::iteration,
                    schema::report_benchmark::uuid,
                ),
                (
                    schema::metric::measure_id,
                    schema::metric::name,
                    schema::metric::value,
                ),
                (
                    schema::boundary::threshold_id,
                    schema::boundary::model_id,
                    schema::boundary::baseline,
                    schema::boundary::lower_limit,
                    schema::boundary::upper_limit,
                )
                    .nullable(),
                (
                    schema::alert::uuid,
                    schema::alert::boundary_limit,
                    schema::alert::status,
                )
                    .nullable(),
            ))
            .into_boxed();
        query = match value {
            LineValue::Metric(measure_id, name) => query
                .filter(schema::metric::measure_id.eq(measure_id))
                .filter(schema::metric::name.eq(name)),
            LineValue::Calculated(_) => {
                let (measure_ids, names): (Vec<_>, Vec<_>) = value.metrics().unzip();
                query
                    // SQLite would otherwise read every metric the measure ever had for each result.
                    .filter((schema::metric::measure_id + 0).eq_any(measure_ids))
                    .filter(schema::metric::name.eq_any(names))
            },
        };
        if let Some(spec_id) = spec_id {
            query = query.filter(schema::report::spec_id.eq(spec_id));
        }
        if search.way == Way::Newest {
            // Every column is one an index already walks, so the limit ends the read. A report's
            // iterations are stored in their order.
            query = query.order((
                schema::report::end_time.desc(),
                schema::report::id.desc(),
                schema::report_benchmark::id.desc(),
            ));
        }
        let rows = query
            .load_iter::<LineReadRow, DefaultLoadingMode>(conn)?
            .map(|row| -> diesel::QueryResult<_> {
                let ((report, end_time, iteration, _), (measure_id, name, value), boundary, alert) =
                    row?;
                let reading = Reading {
                    report,
                    end_time,
                    iteration,
                    value,
                    check: boundary.map(|boundary| point_check(boundary, alert)),
                };
                Ok((reading.age(), 1, (measure_id, name, reading)))
            });
        let Part { read, spent, cut } = whole_points(rows, limit)?;
        let read = match value {
            LineValue::Metric(..) => read.into_iter().map(|(.., reading)| reading).collect(),
            LineValue::Calculated(calculation) => {
                let read = read.into_iter().filter_map(|(measure_id, name, reading)| {
                    Some((calculation.place(measure_id, &name)?, reading))
                });
                calculation.readings(read.collect())
            },
        };
        Ok(Part { read, spent, cut })
    }
}

/// Leave out the oldest points until the plots hold at most `values` together. A plot comes with
/// how many lines it draws, and each of these holds a value, or a null, at every point.
pub(super) fn hold(plots: &mut [(usize, Readings)], values: usize) {
    let points = plots
        .iter()
        .map(|(lines, readings)| (*lines, readings.points()))
        .collect::<Vec<_>>();
    let Ok(held) = within(values, &points, |(lines, points), values| {
        let held = points.len().min(share(values, *lines));
        Ok::<_, Infallible>(Part {
            read: held,
            spent: held.saturating_mul(*lines),
            cut: held < points.len(),
        })
    });
    for (((lines, readings), (_, points)), held) in plots.iter_mut().zip(points).zip(held) {
        if held.cut {
            readings.trim(*lines, points, held.read);
        }
    }
}

impl Readings {
    /// The points that some line has a value at.
    fn points(&self) -> BTreeSet<PointAge> {
        self.rows.iter().map(|(_, reading)| reading.age()).collect()
    }

    /// Leave out the oldest readings until the lines share at most `limit` of their points. Every
    /// line keeps its newest points, up to its part of [`KEPT`] however old they are, and then as
    /// many as the newest points of all the lines leave room for.
    fn trim(&mut self, lines: usize, points: BTreeSet<PointAge>, limit: usize) {
        let own = share(limit, lines.saturating_mul(KEPT));
        let mut newest = vec![BTreeSet::new(); lines];
        for (line, reading) in &self.rows {
            if let Some(newest) = newest.get_mut(*line) {
                newest.insert(reading.age());
                if newest.len() > own {
                    newest.pop_first();
                }
            }
        }
        let mut kept = newest.iter().flatten().copied().collect::<BTreeSet<_>>();
        let mut oldest = None;
        for point in points.into_iter().rev() {
            if kept.len() >= limit && !kept.contains(&point) {
                break;
            }
            kept.insert(point);
            oldest = Some(point);
        }
        self.rows.retain(|(line, reading)| {
            let own = newest.get(*line).and_then(BTreeSet::first).copied();
            oldest
                .into_iter()
                .chain(own)
                .any(|oldest| reading.age() >= oldest)
        });
        self.cut = true;
    }
}

/// One in this many of the points that lines share is kept for the newest of each line.
const KEPT: usize = 4;

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use bencher_json::{DateTime, MetricName, project::report::Iteration};
    use bencher_schema::model::project::{
        branch::head::HeadId, measure::MeasureId, report::ReportId, testbed::TestbedId,
        variant::VariantId,
    };
    use hegel::{TestCase, generators as gs};

    use super::{KEPT, LineRead, LineValue, PointAge, Reading, Readings, hold};
    use crate::{
        budget::Part,
        search::{ReportWindow, Search, Way},
        test_db::{On, Plotted},
    };

    const LINES: usize = 3;

    fn reading(report: i32, iteration: u32) -> Reading {
        Reading {
            report: ReportId::try_from_raw(report).unwrap(),
            // Two reports end in each second, and the later stored are the older.
            end_time: DateTime::try_from(i64::from(100 - report.div_euclid(2))).unwrap(),
            iteration: Iteration(iteration),
            value: 0.0,
            check: None,
        }
    }

    fn by_line(readings: &Readings) -> BTreeMap<usize, BTreeSet<PointAge>> {
        let mut lines: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for (line, reading) in &readings.rows {
            lines.entry(*line).or_default().insert(reading.age());
        }
        lines
    }

    // Kills: more points than the limit, a line with a gap or without its newest point, a line
    // left out, and a cut that is made where none is needed or is not said.
    #[hegel::test]
    #[hegel::explicit_test_case(
        ran = vec![(0_usize, 1_i32, 0_u32), (0, 2, 0), (0, 3, 0), (1, 9, 0)],
        limit = 12_usize
    )]
    #[hegel::explicit_test_case(
        ran = (1_i32..=20)
            .map(|report| (0_usize, report, 0_u32))
            .chain([(1, 30, 0)])
            .collect::<Vec<_>>(),
        limit = 12_usize
    )]
    #[hegel::explicit_test_case(
        ran = (1_i32..=20)
            .map(|report| (0_usize, report, 0_u32))
            .chain([(1, 30, 0), (2, 31, 0)])
            .collect::<Vec<_>>(),
        limit = LINES
    )]
    fn property_trim_keeps_each_lines_newest_points(tc: TestCase) {
        let ran = tc.draw(gs::vecs(gs::tuples!(
            gs::integers::<usize>().min_value(0).max_value(LINES - 1),
            gs::integers::<i32>().min_value(1).max_value(40),
            gs::integers::<u32>().min_value(0).max_value(3)
        )));
        // At least one point for each line, which may be more than the part that is kept for them.
        let limit = tc.draw(gs::integers::<usize>().min_value(LINES).max_value(40));
        let mut readings = Readings {
            rows: ran
                .iter()
                .map(|(line, report, iteration)| (*line, reading(*report, *iteration)))
                .collect(),
            cut: false,
        };
        let before = by_line(&readings);
        let shared = |lines: &BTreeMap<usize, BTreeSet<PointAge>>| {
            lines.values().flatten().collect::<BTreeSet<_>>().len()
        };

        let points = readings.points();
        if points.len() > limit {
            readings.trim(LINES, points, limit);
        }
        let after = by_line(&readings);

        assert!(shared(&after) <= limit);
        assert_eq!(readings.cut, shared(&before) > limit);
        assert_eq!(after == before, !readings.cut);
        let own = limit.div_euclid(KEPT * LINES).max(1);
        for (line, points) in &before {
            let kept = after.get(line).expect("no line is left out");
            assert!(
                points.iter().rev().take(kept.len()).eq(kept.iter().rev()),
                "line {line} keeps its newest"
            );
            assert!(
                kept.len() >= own.min(points.len()),
                "line {line} keeps its own"
            );
        }
    }

    // Kills: plots that each hold as much as one request may, one cut although they fit together,
    // and one that has no more than an equal part while the others leave room.
    #[test]
    fn plots_hold_their_points_together() {
        // By lines and points: 2 lines at 10 points, and 1 line at 4.
        let held = |values: usize| {
            let plot = |lines: usize, points: i32| {
                let rows = (1..=points)
                    .flat_map(|report| (0..lines).map(move |line| (line, reading(report, 0))))
                    .collect();
                (lines, Readings { rows, cut: false })
            };
            let mut plots = [plot(2, 10), plot(1, 4)];
            hold(&mut plots, values);
            plots.map(|(_, readings)| (readings.points().len(), readings.cut))
        };
        assert_eq!(held(24), [(10, false), (4, false)]);
        assert_eq!(held(23), [(9, true), (4, false)]);
        assert_eq!(held(8), [(2, true), (4, false)]);
        assert_eq!(held(4), [(1, true), (2, true)]);
    }

    // Kills: a way of reading that finds other rows than another, or a line that is not told apart
    // by its head, testbed, variant, or name, and newest rows that are not the newest first.
    #[test]
    fn a_line_has_the_same_points_however_it_is_read() {
        let mut plotted = Plotted::new();
        plotted.branch();
        plotted.testbed();
        plotted.threshold();
        for seconds in [3, 1, 2] {
            plotted.report(seconds, &[(1, 2), (2, 1)]);
        }
        for elsewhere in [
            On {
                branch: 2,
                ..On::FIRST
            },
            On {
                testbed: 2,
                ..On::FIRST
            },
        ] {
            plotted.report_on(elsewhere, 2, &[(1, 1)]);
        }
        plotted.report(9, &[(1, 1)]);

        let window = ReportWindow::new(
            vec![TestbedId::try_from_raw(1).unwrap()],
            DateTime::try_from(1).unwrap(),
            Some(DateTime::try_from(5).unwrap()),
            None,
        );
        let line = |metric: &str| LineRead {
            window: window.clone(),
            head_id: HeadId::try_from_raw(1).unwrap(),
            spec_id: None,
            variant_id: VariantId::try_from_raw(1).unwrap(),
            value: LineValue::Metric(
                MeasureId::try_from_raw(1).unwrap(),
                metric.parse::<MetricName>().unwrap(),
            ),
        };
        let mut read = |way: Way, metric: &str, limit: usize| {
            let search = Search {
                window: window.clone(),
                way,
            };
            let part = line(metric).points(&mut plotted.conn, &search, limit);
            let Part { read, spent, cut } = part.unwrap();
            assert!(read.iter().all(|reading| reading.check.is_some()));
            let points = read
                .iter()
                .map(|reading| (reading.end_time.timestamp(), reading.iteration.0))
                .collect::<Vec<_>>();
            (points, spent, cut)
        };
        let newest = vec![(3, 1), (3, 0), (2, 1), (2, 0), (1, 1), (1, 0)];
        assert_eq!(read(Way::Newest, "value", 6), (newest.clone(), 6, false));
        assert_eq!(
            read(Way::Newest, "value", 3),
            (newest.iter().take(3).copied().collect(), 3, true)
        );
        for way in [Way::Reports, Way::Results] {
            let (mut points, spent, cut) = read(way, "value", 6);
            points.sort_unstable_by(|a, b| b.cmp(a));
            assert_eq!((points, spent, cut), (newest.clone(), 6, false), "{way:?}");
            assert_eq!(read(way, "p99", 6), (vec![], 0, false), "{way:?}");
        }
    }
}
