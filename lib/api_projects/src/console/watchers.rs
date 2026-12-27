//! The changepoint models that watch lines, found within a budget.

use bencher_schema::{
    context::DbConnection,
    model::project::threshold::{
        changepoint_watcher::{ChangepointWatchers, UncheckedLine, WatchScope},
        model::ModelId,
    },
};

use crate::budget::{Budget, Part, within};

/// The first changepoint model that watches each line of each part of a request, from the thresholds
/// and changepoint models that the budget lets all parts look at together. A part that has too many
/// of either has no changepoint model.
pub(super) fn first_watchers(
    conn: &mut DbConnection,
    parts: &[Vec<Option<UncheckedLine<'_>>>],
    budget: Budget,
) -> diesel::QueryResult<Vec<Vec<Option<ModelId>>>> {
    let scopes = within(budget.thresholds, parts, |lines, limit| {
        let scope = WatchScope::of_lines(conn, lines)?;
        scope
            .thresholds(conn, limit)
            .map(|thresholds| match thresholds {
                Some(spent) => Part {
                    read: scope,
                    spent,
                    cut: false,
                },
                None => Part {
                    read: WatchScope::default(),
                    spent: 0,
                    cut: true,
                },
            })
    })?;
    let scopes = scopes
        .into_iter()
        .map(|part| part.read)
        .zip(parts)
        .collect::<Vec<_>>();
    let first = within(budget.watchers, &scopes, |(scope, lines), limit| {
        ChangepointWatchers::in_scope(conn, scope, limit).map(|watchers| match watchers {
            Some(watchers) => Part {
                read: lines
                    .iter()
                    .map(|line| watchers.first(line.as_ref()?))
                    .collect(),
                spent: watchers.thresholds(),
                cut: false,
            },
            None => Part {
                read: vec![None; lines.len()],
                spent: 0,
                cut: true,
            },
        })
    })?;
    Ok(first.into_iter().map(|part| part.read).collect())
}
