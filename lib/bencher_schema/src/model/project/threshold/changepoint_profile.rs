//! The profiles on the two sides of a changepoint's step.
//!
//! Both are of one image repository and command, of a job that reports the changepoint's line, and
//! each stays between the step and the line's next changepoint on its side.

use bencher_json::project::profile::{
    JsonChangepointProfile, JsonStepProfile, MissingStepProfileReason,
};
use diesel::{
    Connection as _, ExpressionMethods as _, QueryDsl as _, QueryResult, RunQueryDsl as _,
    SelectableHelper as _,
};

use super::changepoint::{ChangepointLine, ChangepointState, QueryChangepoint};
use crate::{
    context::DbConnection,
    model::project::{
        artifact::{ArtifactId, QueryArtifact},
        branch::version::{QueryVersion, VersionId},
        profile::{
            ProfileSearch, ProfileWalk, ProfiledBenchmark, SearchedReports, SearchedVersions,
        },
    },
    schema,
};

/// The nearest profiles on the two sides of the changepoint's step, or `None` when neither side
/// has one.
pub fn around_step(
    conn: &mut DbConnection,
    changepoint: &QueryChangepoint,
) -> QueryResult<Option<JsonChangepointProfile>> {
    // Every job has a spec.
    if changepoint.spec_id.is_none() {
        return Ok(None);
    }
    // One snapshot, or a profile deleted once it is found would fail the changepoint.
    conn.transaction(|conn| {
        let line = changepoint.line();
        let step = changepoint.version_id;
        let (previous, next) = steps_beside(conn, &line, step)?;
        let mut before = Side::new(conn, &line, SearchedVersions::BeforeStep { step, previous })?;
        let mut after = Side::new(conn, &line, SearchedVersions::FromStep { step, next })?;
        read_nearest(conn, &mut before, &mut after)?;
        let Some(benchmark) = nearest_benchmark(&before, &after) else {
            return Ok(None);
        };
        let (before, missing_before) = before.into_json(conn, &benchmark)?;
        let (after, missing_after) = after.into_json(conn, &benchmark)?;
        Ok(Some(JsonChangepointProfile {
            before,
            missing_before,
            after,
            missing_after,
        }))
    })
}

/// The versions of the line's steps before and after this one.
///
/// A dismissed or silenced changepoint is a step still, a withdrawn one is where no step was, and
/// no user sees a candidate. One step found again a version away is 2 steps here, since nothing
/// tells it from 2 whose profiles would mix.
fn steps_beside(
    conn: &mut DbConnection,
    line: &ChangepointLine,
    step: VersionId,
) -> QueryResult<(Option<VersionId>, Option<VersionId>)> {
    let steps: Vec<_> = QueryChangepoint::on_line(conn, line)?
        .into_iter()
        .filter(|other| match other.status {
            ChangepointState::Active | ChangepointState::Dismissed | ChangepointState::Silenced => {
                true
            },
            ChangepointState::Candidate | ChangepointState::Withdrawn => false,
        })
        .map(|other| other.version_id)
        .collect();
    let previous = steps.iter().copied().filter(|other| *other < step).max();
    let next = steps.iter().copied().filter(|other| *other > step).min();
    Ok((previous, next))
}

/// Read both sides until no profile further away can change which benchmark is nearest.
fn read_nearest(
    conn: &mut DbConnection,
    before: &mut Side<'_>,
    after: &mut Side<'_>,
) -> QueryResult<()> {
    loop {
        let nearest = nearest_pair(before, after).map(|(_, distance)| distance);
        let goes_on = |side: &Side<'_>, other: &Side<'_>| {
            !side.walk.is_over()
                && nearest.is_none_or(|distance| distance > side.walk.walked())
                // While the other side holds none, no more of this one makes a pair.
                && (side.held().next().is_none() || other.held().next().is_some())
        };
        let (reads_before, reads_after) = (goes_on(before, after), goes_on(after, before));
        if !reads_before && !reads_after {
            return Ok(());
        }
        if reads_before {
            before.read(conn)?;
        }
        if reads_after {
            after.read(conn)?;
        }
    }
}

/// The benchmark whose two profiles are nearest to the step, or with no such pair, the one whose
/// only profile is.
fn nearest_benchmark(before: &Side<'_>, after: &Side<'_>) -> Option<ProfiledBenchmark> {
    nearest_pair(before, after)
        .or_else(|| {
            before
                .held()
                .chain(after.held())
                .map(|(benchmark, held)| (benchmark, held.distance))
                .min_by_key(|(_, distance)| *distance)
        })
        .map(|(benchmark, _)| benchmark.clone())
}

/// The benchmark with a profile on both sides that are the fewest versions apart, and how many.
fn nearest_pair<'a>(
    before: &'a Side<'_>,
    after: &Side<'_>,
) -> Option<(&'a ProfiledBenchmark, usize)> {
    before
        .held()
        .filter_map(|(benchmark, held)| {
            let other = after.held_of(benchmark)?;
            Some((benchmark, held.distance + other.distance))
        })
        .min_by_key(|(_, distance)| *distance)
}

/// What was read so far of one side of the step.
struct Side<'a> {
    walk: ProfileWalk<'a>,
    /// The nearest profile of each benchmark, or `None` for one whose every profile was evicted.
    found: Vec<(ProfiledBenchmark, Option<Held>)>,
}

/// A profile whose bytes Bencher still holds.
#[derive(Debug, Clone, Copy)]
struct Held {
    artifact_id: ArtifactId,
    /// How many versions are between it and the step.
    distance: usize,
}

impl<'a> Side<'a> {
    fn new(
        conn: &mut DbConnection,
        line: &'a ChangepointLine,
        versions: SearchedVersions,
    ) -> QueryResult<Self> {
        let walk = ProfileSearch {
            head_id: line.head_id,
            testbed_id: line.testbed_id,
            spec_id: line.spec_id,
            line: Some(line),
            reports: SearchedReports::Own,
            versions,
        }
        .walk(conn)?;
        Ok(Self {
            walk,
            found: Vec::new(),
        })
    }

    fn read(&mut self, conn: &mut DbConnection) -> QueryResult<()> {
        for profile in self.walk.step(conn)? {
            let Some(benchmark) = profile.benchmark(conn)? else {
                continue;
            };
            let held = (!profile.is_evicted).then_some(Held {
                artifact_id: profile.artifact_id,
                distance: profile.distance,
            });
            let known = self.found.iter_mut().find(|(known, _)| *known == benchmark);
            if let Some((_, nearest)) = known {
                *nearest = nearest.or(held);
            } else {
                self.found.push((benchmark, held));
            }
        }
        Ok(())
    }

    fn held(&self) -> impl Iterator<Item = (&ProfiledBenchmark, Held)> {
        self.found
            .iter()
            .filter_map(|(benchmark, held)| held.map(|held| (benchmark, held)))
    }

    fn held_of(&self, benchmark: &ProfiledBenchmark) -> Option<Held> {
        self.held()
            .find_map(|(held_of, held)| (held_of == benchmark).then_some(held))
    }

    fn into_json(
        self,
        conn: &mut DbConnection,
        benchmark: &ProfiledBenchmark,
    ) -> QueryResult<(
        Option<Box<JsonStepProfile>>,
        Option<MissingStepProfileReason>,
    )> {
        if let Some(Held { artifact_id, .. }) = self.held_of(benchmark) {
            let profile = step_json(conn, artifact_id)?;
            return Ok((Some(Box::new(profile)), None));
        }
        let reason = if self.found.iter().any(|(found, _)| found == benchmark) {
            MissingStepProfileReason::Evicted
        } else if self.walk.is_cut() {
            MissingStepProfileReason::Other
        } else {
            MissingStepProfileReason::NeverTaken
        };
        Ok((None, Some(reason)))
    }
}

fn step_json(conn: &mut DbConnection, artifact_id: ArtifactId) -> QueryResult<JsonStepProfile> {
    let (artifact, report, version) = schema::artifact::table
        .inner_join(schema::report::table.inner_join(schema::version::table))
        .filter(schema::artifact::id.eq(artifact_id))
        .select((
            QueryArtifact::as_select(),
            schema::report::uuid,
            QueryVersion::as_select(),
        ))
        .first::<(QueryArtifact, _, QueryVersion)>(conn)?;
    Ok(JsonStepProfile {
        artifact: artifact.into_profile_json(),
        report,
        version: version.into_json(),
    })
}

#[cfg(test)]
mod tests {
    use bencher_json::{
        ArtifactUuid, DateTime,
        project::profile::{JsonStepProfile, MissingStepProfileReason},
    };
    use diesel::{
        Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
        SelectableHelper as _,
        connection::{InstrumentationEvent, SimpleConnection as _},
    };
    use pretty_assertions::assert_eq;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::around_step;
    use crate::{
        context::DbConnection,
        model::{
            organization::OrganizationId,
            project::{
                branch::{head::HeadId, version::VersionId},
                measure::MeasureId,
                threshold::changepoint::{ChangepointId, ChangepointState, QueryChangepoint},
                variant::VariantId,
            },
            spec::SpecId,
        },
        schema, test_db,
        test_util::{
            BaseEntityIds, ChangepointFixture, CreateSpecArgs, JobFixture, ProfileFixture,
            create_base_entities, create_branch_with_head, create_changepoint,
            create_changepoint_fixture, create_head_version, create_measure, create_named_metric,
            create_profile, create_report, create_report_benchmark_for_variant, create_runner,
            create_spec, create_variant, create_version, set_report_spec, setup_test_db,
        },
    };

    const IMAGE: &str = "shop/bench:v1";
    /// Another image that reports the same line.
    const OTHER: &str = "shop/other:v1";
    const COMMAND: &[&str] = &["bench", "--all"];

    /// The first version of the step whose profiles the tests look for.
    const STEP: usize = 20;
    /// Versions 1 to this one are on the line's branch.
    const LAST: usize = 60;

    /// A profile that Bencher took on the line's branch, testbed, and spec, unless it says
    /// otherwise.
    #[derive(Debug, Clone, Copy)]
    struct Taken {
        version: usize,
        start: i64,
        image: &'static str,
        command: &'static [&'static str],
        evicted: bool,
        is: Is,
    }

    /// What sets a profile apart from one that a search may find.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Is {
        OnTheLine,
        /// A file its job left at the path of a profile.
        LeftByTheJob,
        /// Of jobs that report another line of the benchmark each, and not this one.
        OnAnotherVariant,
        OnAnotherMeasure,
        OnAnotherMetric,
        OnAnotherSpec,
        /// On a branch that copied the version.
        OnAnotherBranch,
        /// Of a report whose results are still being written.
        PartWritten,
    }

    const fn taken(version: usize) -> Taken {
        Taken {
            version,
            start: 0,
            image: IMAGE,
            command: COMMAND,
            evicted: false,
            is: Is::OnTheLine,
        }
    }

    const fn of(image: &'static str, version: usize) -> Taken {
        Taken {
            image,
            ..taken(version)
        }
    }

    const fn that(is: Is, version: usize) -> Taken {
        Taken {
            is,
            ..taken(version)
        }
    }

    const fn evicted(version: usize) -> Taken {
        Taken {
            evicted: true,
            ..taken(version)
        }
    }

    struct Lab {
        conn: DbConnection,
        organization_id: OrganizationId,
        fixture: ChangepointFixture,
        other_head: HeadId,
        other_variant: VariantId,
        other_measure: MeasureId,
        versions: Vec<VersionId>,
        spec_id: SpecId,
        other_spec: SpecId,
        runner_id: i32,
        next: u32,
    }

    fn uuid(n: u32) -> String {
        format!("00000000-0000-0000-0000-{n:012}")
    }

    impl Lab {
        fn new() -> Self {
            Self::on(setup_test_db())
        }

        fn on(mut conn: DbConnection) -> Self {
            let BaseEntityIds {
                organization_id,
                project_id,
            } = create_base_entities(&mut conn);
            let mut branch = |n: u32, name: &str| {
                create_branch_with_head(
                    &mut conn,
                    project_id,
                    &uuid(200 + n),
                    name,
                    name,
                    &uuid(300 + n),
                )
            };
            let (main, other) = (branch(0, "main"), branch(1, "other"));
            let [spec_id, other_spec] = ["small", "large"].map(|name| {
                create_spec(
                    &mut conn,
                    CreateSpecArgs {
                        uuid: &uuid(400 + u32::from(name.as_bytes()[0])),
                        name,
                        slug: name,
                        os: "linux",
                        architecture: "x86_64",
                        cpu: 1,
                        memory: 1,
                        disk: 1,
                        network: false,
                    },
                )
            });
            // Its own version is number 0, with no report on it.
            let mut fixture = create_changepoint_fixture(&mut conn, project_id, main, 0);
            fixture.line.spec_id = Some(spec_id);
            let mut versions = vec![fixture.version_id];
            for number in 1..=LAST {
                let number = u32::try_from(number).unwrap();
                let version = create_version(
                    &mut conn,
                    project_id,
                    &uuid(1000 + number),
                    i32::try_from(number).unwrap(),
                    Some(&format!("{number:040}")),
                );
                for head in [main.head_id, other.head_id] {
                    create_head_version(&mut conn, head, version);
                }
                versions.push(version);
            }
            let other_variant = create_variant(
                &mut conn,
                fixture.line.benchmark_id,
                &r#"{"size": 1}"#.parse().unwrap(),
            );
            let other_measure = create_measure(&mut conn, project_id, &uuid(500), "size", "size");
            let runner_id = create_runner(&mut conn);
            Self {
                conn,
                organization_id,
                fixture,
                other_head: other.head_id,
                other_variant,
                other_measure,
                versions,
                spec_id,
                other_spec,
                runner_id,
                next: 10_000,
            }
        }

        fn uuid(&mut self) -> String {
            self.next += 1;
            uuid(self.next)
        }

        /// The report of a job that took the profile, and the profile's UUID.
        fn store(&mut self, taken: Taken) -> ArtifactUuid {
            let line = self.fixture.line.clone();
            let report_uuid = self.uuid();
            let report_id = create_report(
                &mut self.conn,
                &report_uuid,
                line.project_id,
                if taken.is == Is::OnAnotherBranch {
                    self.other_head
                } else {
                    line.head_id
                },
                self.versions[taken.version],
                line.testbed_id,
            );
            let spec_id = if taken.is == Is::OnAnotherSpec {
                self.other_spec
            } else {
                self.spec_id
            };
            set_report_spec(&mut self.conn, report_id, spec_id);
            diesel::update(schema::report::table.filter(schema::report::id.eq(report_id)))
                .set(schema::report::start_time.eq(DateTime::TEST.timestamp() + taken.start))
                .execute(&mut self.conn)
                .unwrap();
            let (row, metric) = (self.uuid(), self.uuid());
            let row = create_report_benchmark_for_variant(
                &mut self.conn,
                &row,
                report_id,
                0,
                line.benchmark_id,
                if taken.is == Is::OnAnotherVariant {
                    self.other_variant
                } else {
                    line.variant_id
                },
            );
            create_named_metric(
                &mut self.conn,
                &metric,
                row,
                if taken.is == Is::OnAnotherMeasure {
                    self.other_measure
                } else {
                    line.measure_id
                },
                &if taken.is == Is::OnAnotherMetric {
                    "p99".parse().unwrap()
                } else {
                    line.metric
                },
                1.0,
            );
            let artifact_id = create_profile(
                &mut self.conn,
                JobFixture {
                    project_id: line.project_id,
                    organization_id: self.organization_id,
                    report_id,
                    spec_id,
                },
                ProfileFixture {
                    runner_id: self.runner_id,
                    image: taken.image,
                    command: taken.command,
                    path: "profile.pprof",
                    evicted: taken.evicted,
                    by_the_job: taken.is == Is::LeftByTheJob,
                },
            );
            if taken.is != Is::PartWritten {
                diesel::insert_into(schema::job_duration_by_report::table)
                    .values((
                        schema::job_duration_by_report::report_id.eq(report_id),
                        schema::job_duration_by_report::job_duration.eq(1),
                    ))
                    .execute(&mut self.conn)
                    .unwrap();
            }
            schema::artifact::table
                .filter(schema::artifact::id.eq(artifact_id))
                .select(schema::artifact::uuid)
                .first(&mut self.conn)
                .unwrap()
        }

        fn changepoint(&mut self, version: usize, state: ChangepointState) -> ChangepointId {
            let fixture = ChangepointFixture {
                version_id: self.versions[version],
                ..self.fixture.clone()
            };
            create_changepoint(&mut self.conn, &fixture, state, DateTime::TEST)
        }

        fn around(&mut self, id: ChangepointId) -> Option<(FoundSide, FoundSide)> {
            let changepoint = schema::changepoint::table
                .filter(schema::changepoint::id.eq(id))
                .select(QueryChangepoint::as_select())
                .first(&mut self.conn)
                .unwrap();
            let profile = around_step(&mut self.conn, &changepoint).unwrap()?;
            for (profile, missing) in [
                (&profile.before, profile.missing_before),
                (&profile.after, profile.missing_after),
            ] {
                assert_ne!(profile.is_some(), missing.is_some(), "{profile:?}");
            }
            Some((
                side(profile.before.as_deref(), profile.missing_before),
                side(profile.after.as_deref(), profile.missing_after),
            ))
        }
    }

    /// The profile of one side, or why it has none.
    type FoundSide = Result<ArtifactUuid, MissingStepProfileReason>;

    fn side(
        profile: Option<&JsonStepProfile>,
        missing: Option<MissingStepProfileReason>,
    ) -> FoundSide {
        profile.map_or_else(
            || Err(missing.expect("a reason")),
            |profile| Ok(profile.artifact.uuid),
        )
    }

    struct Case {
        name: &'static str,
        taken: &'static [Taken],
        /// The other changepoints on the line.
        steps: &'static [(usize, ChangepointState)],
        /// Which of `taken` is on each side.
        found: Option<(Expected, Expected)>,
    }

    type Expected = Result<usize, MissingStepProfileReason>;

    const NEVER: Expected = Err(MissingStepProfileReason::NeverTaken);
    const EVICTED: Expected = Err(MissingStepProfileReason::Evicted);

    const fn case(
        name: &'static str,
        taken: &'static [Taken],
        found: Option<(Expected, Expected)>,
    ) -> Case {
        beside(name, &[], taken, found)
    }

    const fn beside(
        name: &'static str,
        steps: &'static [(usize, ChangepointState)],
        taken: &'static [Taken],
        found: Option<(Expected, Expected)>,
    ) -> Case {
        Case {
            name,
            taken,
            steps,
            found,
        }
    }

    const CASES: &[Case] = &[
        case(
            "the last before the step and the first from it on",
            &[taken(18), taken(19), taken(20), taken(21)],
            Some((Ok(1), Ok(2))),
        ),
        case(
            "further from the step",
            &[taken(1), taken(LAST)],
            Some((Ok(0), Ok(1))),
        ),
        case(
            "of 2 runs of each version, the later before the step and the earlier after it",
            &[
                Taken {
                    start: 5,
                    ..taken(19)
                },
                taken(19),
                Taken {
                    start: 5,
                    ..taken(20)
                },
                taken(20),
            ],
            Some((Ok(0), Ok(3))),
        ),
        case("only before", &[taken(17)], Some((Ok(0), NEVER))),
        case("only after", &[taken(20)], Some((NEVER, Ok(0)))),
        case(
            "an evicted one before",
            &[evicted(19), taken(20)],
            Some((EVICTED, Ok(1))),
        ),
        case(
            "an evicted one after",
            &[taken(19), evicted(21)],
            Some((Ok(0), EVICTED)),
        ),
        case(
            "an evicted one nearer than one still held",
            &[taken(18), evicted(19), evicted(20), taken(21)],
            Some((Ok(0), Ok(3))),
        ),
        case(
            "an evicted one further than one still held",
            &[evicted(18), taken(19), taken(20), evicted(21)],
            Some((Ok(1), Ok(2))),
        ),
        case("only evicted ones", &[evicted(19), evicted(20)], None),
        case("none", &[], None),
        beside(
            "a step right after",
            &[(21, ChangepointState::Active)],
            &[taken(19), taken(21)],
            Some((Ok(0), NEVER)),
        ),
        beside(
            "a step after the profile",
            &[(22, ChangepointState::Active)],
            &[taken(19), taken(21), taken(22)],
            Some((Ok(0), Ok(1))),
        ),
        beside(
            "a step before, whose first version is this side's",
            &[(18, ChangepointState::Active)],
            &[taken(17), taken(18), taken(20)],
            Some((Ok(1), Ok(2))),
        ),
        beside(
            "no profile since the step before",
            &[(18, ChangepointState::Active)],
            &[taken(17), taken(20)],
            Some((NEVER, Ok(1))),
        ),
        beside(
            "the nearest of the steps on each side",
            &[
                (15, ChangepointState::Active),
                (17, ChangepointState::Active),
                (23, ChangepointState::Active),
                (25, ChangepointState::Active),
            ],
            &[taken(16), taken(24)],
            None,
        ),
        beside(
            "dismissed and silenced steps, which are steps still",
            &[
                (19, ChangepointState::Dismissed),
                (21, ChangepointState::Silenced),
            ],
            &[taken(18), taken(21)],
            None,
        ),
        beside(
            "this step found again a version later, which is another step still",
            &[(19, ChangepointState::Dismissed)],
            &[taken(18), taken(20)],
            Some((NEVER, Ok(1))),
        ),
        beside(
            "withdrawn ones and candidates, which are none",
            &[
                (19, ChangepointState::Withdrawn),
                (18, ChangepointState::Candidate),
                (21, ChangepointState::Withdrawn),
                (22, ChangepointState::Candidate),
            ],
            &[taken(17), taken(23)],
            Some((Ok(0), Ok(1))),
        ),
        beside(
            "another on the same version",
            &[(20, ChangepointState::Dismissed)],
            &[taken(19), taken(21)],
            Some((Ok(0), Ok(1))),
        ),
        case(
            "another tag of the image",
            &[taken(19), of("shop/bench:v2", 20)],
            Some((Ok(0), Ok(1))),
        ),
        case(
            "of 2 images, the one nearest on both sides together",
            &[of(OTHER, 19), taken(18), taken(20), of(OTHER, 23)],
            Some((Ok(1), Ok(2))),
        ),
        case(
            "an image nearest on both sides together, past where the other ends",
            &[of(OTHER, 4), taken(2), of(OTHER, 35), taken(20)],
            Some((Ok(1), Ok(3))),
        ),
        case(
            "an image nearest on both sides together, though the other is nearer on one",
            &[of(OTHER, 9), taken(2), taken(25), of(OTHER, 30)],
            Some((Ok(0), Ok(3))),
        ),
        case(
            "an image with a profile on each side over a nearer one with only one",
            &[of(OTHER, 19), taken(1), taken(LAST)],
            Some((Ok(1), Ok(2))),
        ),
        case(
            "an image on each side",
            &[taken(17), of(OTHER, 21)],
            Some((NEVER, Ok(1))),
        ),
        case(
            "an image on each side, one of them evicted on the other",
            &[taken(19), of(OTHER, 21), evicted(22)],
            Some((Ok(0), EVICTED)),
        ),
        case(
            "2 commands of an image",
            &[
                Taken {
                    command: &["bench"],
                    ..taken(19)
                },
                taken(18),
                taken(20),
            ],
            Some((Ok(1), Ok(2))),
        ),
        case(
            "jobs that do not report the line",
            &[
                taken(18),
                that(Is::OnAnotherVariant, 19),
                that(Is::OnAnotherMeasure, 19),
                that(Is::OnAnotherMetric, 19),
                taken(20),
            ],
            Some((Ok(0), Ok(4))),
        ),
        case(
            "a report whose results are part written",
            &[taken(18), that(Is::PartWritten, 19), taken(20)],
            Some((Ok(0), Ok(2))),
        ),
        case(
            "a file of the job at its path",
            &[taken(18), that(Is::LeftByTheJob, 19), taken(20)],
            Some((Ok(0), Ok(2))),
        ),
        case(
            "another spec",
            &[taken(18), that(Is::OnAnotherSpec, 19), taken(20)],
            Some((Ok(0), Ok(2))),
        ),
        case(
            "another branch's run of a version",
            &[taken(18), that(Is::OnAnotherBranch, 19), taken(20)],
            Some((Ok(0), Ok(2))),
        ),
    ];

    /// Kills: a side that is not the nearest to the step, or on the wrong side of it, one past the
    /// changepoint beside it, a bound that no user sees or that is no step, 2 profiles of 2 images
    /// or commands, a profile of a job that is not on the line, and the wrong reason.
    #[test]
    fn each_side_is_the_nearest_profile_with_no_other_step_between() {
        for Case {
            name,
            taken,
            steps,
            found,
        } in CASES
        {
            let mut lab = Lab::new();
            let stored: Vec<_> = taken.iter().map(|taken| lab.store(*taken)).collect();
            for &(version, state) in *steps {
                lab.changepoint(version, state);
            }
            let id = lab.changepoint(STEP, ChangepointState::Active);
            let place = |side: FoundSide| {
                side.map(|uuid| stored.iter().position(|stored| *stored == uuid).unwrap())
            };
            let around = lab
                .around(id)
                .map(|(before, after)| (place(before), place(after)));
            assert_eq!(around, *found, "{name}");
        }
    }

    /// Kills a search that a changepoint's status turns off or moves.
    #[test]
    fn every_status_has_the_same_profiles() {
        let mut lab = Lab::new();
        let (before, after) = (lab.store(taken(19)), lab.store(taken(20)));
        for state in [
            ChangepointState::Active,
            ChangepointState::Dismissed,
            ChangepointState::Silenced,
            ChangepointState::Withdrawn,
        ] {
            let id = lab.changepoint(STEP, state);
            assert_eq!(lab.around(id), Some((Ok(before), Ok(after))), "{state:?}");
        }
    }

    /// Kills: a side that names another report or version than its profile's, and one that says
    /// Bencher did not take it.
    #[test]
    fn a_side_names_its_report_and_its_version() {
        let mut lab = Lab::new();
        let uuid = lab.store(taken(19));
        lab.store(taken(20));
        let id = lab.changepoint(STEP, ChangepointState::Active);
        let changepoint = QueryChangepoint::get(&mut lab.conn, id).unwrap();
        let profile = around_step(&mut lab.conn, &changepoint).unwrap().unwrap();
        let before = profile.before.unwrap();
        assert_eq!(before.artifact.profile, Some(true));
        assert_eq!(before.version.number.0, 19);
        assert_eq!(
            before.version.hash.unwrap().to_string(),
            format!("{:040}", 19)
        );
        let report: String = schema::artifact::table
            .inner_join(schema::report::table)
            .filter(schema::artifact::uuid.eq(uuid))
            .select(schema::report::uuid)
            .first(&mut lab.conn)
            .unwrap();
        assert_eq!(before.report.to_string(), report);
    }

    /// Kills a side said to have no profile when its search ended before it read them all.
    #[test]
    fn a_side_that_ends_before_it_read_every_profile_does_not_know() {
        let mut lab = Lab::new();
        let before = lab.store(taken(19));
        for _ in 0..1024 {
            lab.store(of(OTHER, 20));
        }
        let id = lab.changepoint(STEP, ChangepointState::Active);
        assert_eq!(
            lab.around(id),
            Some((Ok(before), Err(MissingStepProfileReason::Other)))
        );
    }

    /// Kills a side said to have no profile when there are more versions than its search walks, one
    /// said not to know when the next step ends them, one that then misses the profile near the step,
    /// and one that hides that it was evicted.
    #[test]
    fn a_side_with_more_versions_than_it_walks_does_not_know_what_is_past_them() {
        for (near, to_the_end, to_the_next_step) in [
            (None, Err(MissingStepProfileReason::Other), NEVER.map(drop)),
            (Some(taken(21)), Ok(()), Ok(())),
            (Some(evicted(21)), EVICTED.map(drop), EVICTED.map(drop)),
        ] {
            let mut lab = Lab::new();
            let before = lab.store(taken(19));
            let after = near.map(|near| lab.store(near));
            let line = lab.fixture.line.clone();
            for _ in 0..256 {
                let uuid = lab.uuid();
                let version = create_version(&mut lab.conn, line.project_id, &uuid, 99, None);
                create_head_version(&mut lab.conn, line.head_id, version);
            }
            let id = lab.changepoint(STEP, ChangepointState::Active);
            let found = |side: Result<(), _>| Some((Ok(before), side.map(|()| after.unwrap())));
            assert_eq!(lab.around(id), found(to_the_end), "{near:?}");
            lab.changepoint(LAST, ChangepointState::Active);
            assert_eq!(lab.around(id), found(to_the_next_step), "{near:?}");
        }
    }

    /// Kills a profile deleted between the search and the read of it that fails the changepoint.
    #[test]
    fn a_profile_deleted_at_any_moment_never_fails_the_changepoint() {
        let dir = tempfile::tempdir().unwrap();
        for moment in 0.. {
            let path = dir.path().join(format!("{moment}.db"));
            test_db::copy_template_to(&path).unwrap();
            let open = || {
                let mut conn = DbConnection::establish(path.to_str().unwrap()).unwrap();
                conn.batch_execute(
                    "PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA synchronous = OFF",
                )
                .unwrap();
                conn
            };
            let mut lab = Lab::on(open());
            lab.store(taken(19));
            lab.store(taken(20));
            let id = lab.changepoint(STEP, ChangepointState::Active);
            let changepoint = QueryChangepoint::get(&mut lab.conn, id).unwrap();
            let version = i32::from(lab.versions[19]);
            let mut other = open();
            let started = Arc::new(AtomicUsize::new(0));
            let statements = Arc::clone(&started);
            lab.conn
                .set_instrumentation(move |event: InstrumentationEvent<'_>| {
                    if matches!(event, InstrumentationEvent::StartQuery { .. })
                        && statements.fetch_add(1, Ordering::SeqCst) == moment
                    {
                        other
                            .batch_execute(&format!(
                                "DELETE FROM report WHERE version_id = {version}"
                            ))
                            .unwrap();
                    }
                });
            let profile = around_step(&mut lab.conn, &changepoint)
                .unwrap_or_else(|error| panic!("deleted at statement {moment}: {error}"))
                .unwrap();
            assert!(profile.after.is_some(), "{moment}");
            assert_ne!(
                profile.before.is_some(),
                profile.missing_before.is_some(),
                "{moment}"
            );
            if started.load(Ordering::SeqCst) <= moment {
                assert!(profile.before.is_some(), "never deleted");
                break;
            }
        }
    }
}
