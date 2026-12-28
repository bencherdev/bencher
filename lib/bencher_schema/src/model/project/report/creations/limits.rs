#![cfg(feature = "plus")]

use std::num::NonZeroU32;

use dropshot::HttpError;

use crate::{context::RateLimiting, macros::rate_limit::CreationUsage};

/// How many of one resource a report creates before it counts the project's again, so that reports
/// side by side cannot pass the daily limit by much.
const CREATIONS_PER_COUNT: u32 = 1 << 8;

/// What one report creates of one resource, none of it counted before the first.
#[derive(Default)]
pub(super) struct Creations(Option<Counted>);

/// The project's creations as last counted, and those of the report since.
struct Counted {
    usage: CreationUsage,
    since: u32,
}

impl Creations {
    /// Take one more, or refuse it. At the limit nothing is counted again.
    pub(super) async fn create<F>(
        &mut self,
        rate_limiting: &RateLimiting,
        count: F,
    ) -> Result<(), HttpError>
    where
        F: AsyncFnOnce() -> Result<CreationUsage, HttpError>,
    {
        let counted = match self.0.take() {
            Some(counted)
                if counted.since < CREATIONS_PER_COUNT || counted.usage.is_full(rate_limiting) =>
            {
                counted
            },
            _ => Counted {
                usage: count().await?,
                since: 0,
            },
        };
        self.0
            .insert(counted)
            .usage
            .check(rate_limiting, NonZeroU32::MIN)?;
        self.add();
        Ok(())
    }

    /// Add one that is created with something else. Before the first count there is nothing to add
    /// it to, and that count finds it.
    pub(super) fn add(&mut self) {
        if let Some(Counted { usage, since }) = &mut self.0 {
            usage.add();
            *since += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use dropshot::ClientErrorStatusCode;

    use super::{CREATIONS_PER_COUNT, Creations};
    use crate::{
        context::RateLimiting,
        error::BencherResource,
        macros::rate_limit::CreationUsage,
        model::project::QueryProject,
        test_util::{create_base_entities, setup_test_db},
    };

    // Fails if a report counts for each item, never counts again, takes more than what is left at
    // its last count, or counts again once nothing is left, also where that is just as it would
    // count again. Also fails if a project is held to the limit of the other kind of project.
    #[tokio::test]
    async fn creations_are_counted_once_until_many_are_made() {
        let project = project();
        for (is_claimed, limits) in [
            (true, RateLimiting::max_with_creation_limits(0, 1000)),
            (false, RateLimiting::max_with_creation_limits(1000, 0)),
        ] {
            // What the project holds at each count, for a limit of 1,000: other reports create too.
            for (held, taken) in [
                (vec![0, 999], CREATIONS_PER_COUNT + 1),
                (vec![0, 1000], CREATIONS_PER_COUNT),
                (vec![1000 - CREATIONS_PER_COUNT], CREATIONS_PER_COUNT),
                (vec![990], 10),
                (vec![1000], 0),
                (vec![2000], 0),
            ] {
                let mut counts = held.iter().copied();
                let mut creations = Creations::default();
                let mut created = 0;
                for _ in 0..1000 {
                    let result = creations
                        .create(&limits, async || {
                            Ok(CreationUsage::of(
                                project.clone(),
                                is_claimed,
                                BencherResource::Benchmark,
                                counts.next().expect("Counted once more"),
                            ))
                        })
                        .await;
                    match result {
                        Ok(()) => created += 1,
                        Err(e) => {
                            assert_eq!(e.status_code, ClientErrorStatusCode::TOO_MANY_REQUESTS);
                        },
                    }
                }
                assert_eq!(created, taken, "{is_claimed} {held:?}");
                assert_eq!(counts.next(), None, "{is_claimed} {held:?}");
            }
        }
    }

    // Fails if what is created along with something else is not taken from what is left, or if it
    // is added before there is a count, which then holds it twice.
    #[tokio::test]
    async fn what_is_created_along_with_something_else_counts() {
        let limits = RateLimiting::max_with_creation_limits(10, 10);
        let project = project();
        let mut creations = Creations::default();
        creations.add();
        let mut created = 0;
        for _ in 0..10 {
            let result = creations
                .create(&limits, async || {
                    Ok(CreationUsage::of(
                        project.clone(),
                        true,
                        BencherResource::Variant,
                        1,
                    ))
                })
                .await;
            created += u32::from(result.is_ok());
            creations.add();
        }
        // 1 before the count, then 1 along with each: 5 of the 9 left.
        assert_eq!(created, 5);
    }

    fn project() -> QueryProject {
        let mut conn = setup_test_db();
        let project_id = create_base_entities(&mut conn).project_id;
        QueryProject::get(&mut conn, project_id).unwrap()
    }
}
