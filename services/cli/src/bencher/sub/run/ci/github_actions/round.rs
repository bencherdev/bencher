use std::collections::{BTreeMap, HashMap, HashSet};

use bencher_comment::{CommentTag, GroupComment, ReportComment, Section, SectionCheck};
use bencher_json::{GitHash, ProjectSlug, ProjectUuid, ReportUuid};
use octocrab::models::CommentId;

use super::{
    external_id::{ExternalId, Kind},
    section::{SectionKey, by_check_run, by_key},
};

/// The rounds a write may take before it gives up on settling.
const MAX_ROUNDS: usize = 8;

/// The job that writes its section: its Project, the head SHA, and its own section.
pub struct Writer<'a> {
    pub project: ProjectUuid,
    pub project_slug: &'a ProjectSlug,
    pub head_sha: GitHash,
    pub own: OwnSection<'a>,
}

/// The writer's own section, from its own check and its own report, never from the list.
pub struct OwnSection<'a> {
    pub key: SectionKey,
    pub check: SectionCheck,
    pub report: &'a ReportComment,
}

/// What a round does next, decided from what the job knows, with no I/O.
pub enum Plan {
    /// Fetch these reports, then plan the round again.
    Fetch(Vec<Want>),
    /// A newer check run than the writer's holds its key.
    Stale,
    /// The target holds every section already. It is settled once no report is missing.
    Hold { settled: bool },
    /// Write these sections to the target.
    Write(Sections),
}

/// A report of another section to fetch, in the state of its check.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Want {
    pub report: ReportUuid,
    pub kind: Kind,
    pub pending: bool,
}

/// The other sections, and the reports of theirs, in the state of their checks, that could not
/// be fetched.
pub struct Sections {
    pub others: BTreeMap<SectionKey, SectionCheck>,
    pub missing: HashSet<ReportState>,
}

/// A report in the state of its check: a pending section's report does not stand for its
/// completed one.
pub type ReportState = (ReportUuid, bool);

/// The state of a write across its rounds.
pub struct State {
    /// The rounds started.
    rounds: usize,
    listed: Vec<SectionCheck>,
    comments: Comments,
    deleted: HashSet<CommentId>,
    /// Whether a write has landed, or the target held the sections, after which a failure is a warning.
    posted: bool,
    /// The reports that could not be fetched when this job last wrote the target.
    rendered_without: HashSet<ReportState>,
    /// The reports fetched, kept for the whole write.
    fetched: HashMap<ReportState, ReportComment>,
    /// The reports whose fetch failed this round, tried again the next.
    failed: HashSet<ReportState>,
}

/// The comments of the Project: the group comment with the lowest ID, and today's comments.
pub struct Comments {
    group: Option<(CommentId, String)>,
    /// Lowest ID first.
    job: Vec<(CommentId, String)>,
}

impl Writer<'_> {
    /// Every section's check run, the writer's own included, in ID order as the target holds them.
    fn records(&self, others: &BTreeMap<SectionKey, SectionCheck>) -> Vec<SectionCheck> {
        let mut records = others
            .values()
            .chain([&self.own.check])
            .cloned()
            .collect::<Vec<_>>();
        records.sort_by_key(|record| record.id);
        records
    }
}

impl State {
    pub fn new(listed: Vec<SectionCheck>, comments: Comments) -> Self {
        Self {
            rounds: 0,
            listed,
            comments,
            deleted: HashSet::new(),
            posted: false,
            rendered_without: HashSet::new(),
            fetched: HashMap::new(),
            failed: HashSet::new(),
        }
    }

    /// The next step of the round.
    /// A `t` section needs its report for a key, so its report is fetched first;
    /// a `c` section's only when it is the newest of its key.
    pub fn plan(&self, writer: &Writer<'_>) -> Plan {
        let recorded = self.comments.records(writer.project_slug, &writer.head_sha);
        let mut wants = Vec::new();
        let mut missing = HashSet::new();
        let mut keyed = Vec::new();
        for candidate in by_check_run(
            self.listed.clone(),
            recorded,
            writer.project,
            writer.own.check.id,
        ) {
            let ExternalId { report, kind, .. } = candidate.external_id;
            let report = if let (Kind::Tag { .. }, Some(report)) = (kind, report) {
                let want = Want {
                    report,
                    kind,
                    pending: candidate.check.conclusion.is_none(),
                };
                self.report(want, &mut wants, &mut missing)
            } else {
                None
            };
            if let Some(key) = SectionKey::new(kind, &candidate.check, report) {
                keyed.push((key, candidate.check));
            }
        }
        if !wants.is_empty() {
            return Plan::Fetch(wants);
        }
        let Some(others) = by_key(keyed, &writer.own.key, writer.own.check.id) else {
            return Plan::Stale;
        };
        for check in others.values() {
            if let Some(ExternalId {
                report: Some(report),
                kind: kind @ Kind::CiId,
                ..
            }) = ExternalId::parse(&check.external_id)
            {
                let want = Want {
                    report,
                    kind,
                    pending: check.conclusion.is_none(),
                };
                self.report(want, &mut wants, &mut missing);
            }
        }
        if !wants.is_empty() {
            return Plan::Fetch(wants);
        }
        // A report this job could not render before, and can now, makes its last render stale.
        let held = !self
            .rendered_without
            .iter()
            .any(|report| self.fetched.contains_key(report))
            && self.comments.holds(
                writer.project_slug,
                &writer.head_sha,
                &writer.records(&others),
            );
        if held {
            Plan::Hold {
                settled: missing.is_empty(),
            }
        } else {
            Plan::Write(Sections { others, missing })
        }
    }

    /// The fetched report, else `None` with the report wanted, or missing once its fetch failed.
    fn report(
        &self,
        want: Want,
        wants: &mut Vec<Want>,
        missing: &mut HashSet<ReportState>,
    ) -> Option<&ReportComment> {
        let state = (want.report, want.pending);
        if let Some(report) = self.fetched.get(&state) {
            return Some(report);
        }
        if self.failed.contains(&state) {
            missing.insert(state);
        } else if !wants.contains(&want) {
            wants.push(want);
        }
        None
    }

    /// A fetch's answer: a report is kept for the whole write, a failure only for this round.
    pub fn fetched(&mut self, want: Want, report: Option<ReportComment>) {
        let state = (want.report, want.pending);
        if let Some(report) = report {
            self.fetched
                .insert(state, report.with_pending(want.pending));
        } else {
            self.failed.insert(state);
        }
    }

    /// Start a round, `false` once the write has used its rounds.
    /// A new round tries every failed fetch again.
    pub fn start_round(&mut self) -> bool {
        if self.rounds == MAX_ROUNDS {
            return false;
        }
        self.rounds += 1;
        self.failed.clear();
        true
    }

    /// The group comment rendered with the writer's own section and these others.
    pub fn group<'s>(
        &'s self,
        writer: &'s Writer<'_>,
        others: &BTreeMap<SectionKey, SectionCheck>,
    ) -> GroupComment<'s> {
        let others = others
            .iter()
            .map(|(key, check)| {
                let report = ExternalId::parse(&check.external_id)
                    .and_then(|external_id| external_id.report)
                    .and_then(|report| self.fetched.get(&(report, check.conclusion.is_none())));
                Section::new(key.ci_id(), check.clone(), report)
            })
            .collect();
        GroupComment::new(
            writer.own.key.ci_id(),
            writer.own.check.clone(),
            writer.own.report,
            others,
            writer.head_sha.clone(),
        )
    }

    /// The target holds the sections, or a comment was created, so a failure from here on is a
    /// warning.
    pub fn mark_posted(&mut self) {
        self.posted = true;
    }

    /// The job wrote `body` to the comment, rendered without the `missing` reports.
    pub fn wrote(&mut self, id: CommentId, body: String, missing: HashSet<ReportState>) {
        self.posted = true;
        self.comments.wrote(id, body);
        self.rendered_without = missing;
    }

    pub fn is_posted(&self) -> bool {
        self.posted
    }

    /// Today's comments that the group comment replaces, each once.
    pub fn take_old(&mut self) -> Vec<CommentId> {
        self.comments
            .old()
            .into_iter()
            .filter(|old| self.deleted.insert(*old))
            .collect()
    }

    pub fn comments(&self) -> &Comments {
        &self.comments
    }

    /// The comments as read again.
    pub fn set_comments(&mut self, comments: Comments) {
        self.comments = comments;
    }

    /// The target as read back.
    pub fn read_back(&mut self, id: CommentId, body: String) {
        self.comments.wrote(id, body);
    }

    /// The check runs as listed again.
    pub fn relist(&mut self, listed: Vec<SectionCheck>) {
        self.listed = listed;
    }
}

impl Comments {
    /// The comments that the job's author wrote, read by their tags.
    pub fn new(comments: Vec<(CommentId, String)>, project: &ProjectSlug) -> Self {
        let mut group: Option<(CommentId, String)> = None;
        let mut job = Vec::new();
        for (id, body) in comments {
            match CommentTag::parse(&body, project) {
                Some(CommentTag::Group(_)) => {
                    if group.as_ref().is_none_or(|(lowest, _)| id < *lowest) {
                        group = Some((id, body));
                    }
                },
                Some(CommentTag::Job) => job.push((id, body)),
                None => {},
            }
        }
        job.sort_by_key(|(id, _)| *id);
        Self { group, job }
    }

    /// The group comment with the lowest ID.
    pub fn group(&self) -> Option<(CommentId, &str)> {
        self.group.as_ref().map(|(id, body)| (*id, body.as_str()))
    }

    /// The group comment, else today's comment with the lowest ID, which the job takes over.
    pub fn target_id(&self) -> Option<CommentId> {
        self.group.as_ref().or(self.job.first()).map(|(id, _)| *id)
    }

    /// Today's comments that the group comment replaces.
    fn old(&self) -> Vec<CommentId> {
        self.job.iter().map(|(id, _)| *id).collect()
    }

    fn wrote(&mut self, id: CommentId, body: String) {
        self.job.retain(|(job, _)| *job != id);
        self.group = Some((id, body));
    }

    /// Whether the group comment's tag is for the head SHA and it holds exactly these records.
    fn holds(&self, project: &ProjectSlug, head_sha: &GitHash, records: &[SectionCheck]) -> bool {
        let mut held = self.records(project, head_sha);
        held.sort_by_key(|record| record.id);
        held == records
    }

    /// The check runs that the group comment holds, when its tag is for the head SHA.
    fn records(&self, project: &ProjectSlug, head_sha: &GitHash) -> Vec<SectionCheck> {
        self.group
            .as_ref()
            .filter(|(_, body)| {
                CommentTag::parse(body, project) == Some(CommentTag::Group(head_sha.clone()))
            })
            .map_or_default(|(_, body)| SectionCheck::parse_all(body))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};

    use bencher_comment::{MAX_LENGTH, ReportComment, SectionCheck, SubAdapter, group_tag};
    use bencher_json::{GitHash, ProjectSlug, ReportUuid};
    use hegel::{Generator as _, TestCase, generators as gs};

    use super::{
        Comments, MAX_ROUNDS, OwnSection, Plan, SectionKey, Sections, State, Want, Writer,
    };

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_PROJECT: &str = "33333333-3333-4333-8333-333333333333";
    const SLUG: &str = "project";
    const HEAD_SHA: &str = "f1e2d3c4b5a697887766554433221100ffeeddcc";
    const OLD_SHA: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
    const TIME: &str = "2026-01-01T00:00:00Z";
    /// The writer's own check run, with other jobs' IDs on either side.
    const OWN: u64 = 100;
    /// A check run of an older push, which only that push's comment records.
    const GHOST: u64 = 300;
    /// The ID of the comment the writer creates.
    const CREATED: u64 = 50;
    /// The ID of a group comment on the pull request.
    const GROUP: u64 = 5;
    /// A job whose report never comes, newer than any other.
    const NEVER_ID: u64 = 200;
    const OWN_TESTBED: &str = "base";
    const CI_IDS: [&str; 3] = ["own", "a", "b"];
    const TESTBEDS: [&str; 3] = [OWN_TESTBED, "x", "y"];
    const PENDING_NOTICE: &str = "Results pending until the remote job finishes.";

    /// How far a check run has come.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Stage {
        Started,
        Pending,
        Done,
    }

    /// What keys a job's section: its `--ci-id`, else the Testbed of its report.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Key {
        CiId(&'static str),
        Testbed(&'static str),
    }

    /// Another job on the head SHA, at the stage it ends at.
    #[derive(Debug, Clone)]
    struct Job {
        id: u64,
        key: Key,
        stage: Stage,
        /// A job of another Project, never a section.
        foreign: bool,
        /// The first rounds in which its report cannot be fetched: while pending, then once done.
        fails: [u8; 2],
    }

    /// A comment on the pull request.
    #[derive(Debug, Clone)]
    enum Body {
        /// The group comment for the head SHA, or for an older one, holding these check runs.
        Group {
            head: bool,
            records: Vec<(u64, Stage)>,
        },
        /// Today's comment of a single job.
        Today,
        /// The group comment of another Project.
        OtherProject,
        /// A comment with no tag.
        Plain,
    }

    /// The pull request as the writer finds it, round by round.
    #[derive(Debug, Clone)]
    struct World {
        own: Key,
        jobs: Vec<Job>,
        comments: Vec<(u64, Body)>,
        /// What each round's list of the check runs answers; the last repeats.
        lists: Vec<Vec<(u64, Stage)>>,
        /// What another job writes to the target while the writer waits in each round.
        overwrites: Vec<Option<Body>>,
    }

    /// How a write ended.
    #[derive(Debug, PartialEq, Eq)]
    enum End {
        Settled,
        Stale,
        GaveUp,
    }

    /// What a write did to the pull request.
    struct Run {
        end: End,
        writes: usize,
        target: Option<u64>,
        comments: BTreeMap<u64, String>,
        /// The body of the job's last write.
        rendered: Option<String>,
    }

    impl World {
        fn job(&self, id: u64) -> Option<&Job> {
            self.jobs.iter().find(|job| job.id == id)
        }

        /// The check run `id` at `stage`, as GitHub lists it and as a comment records it.
        fn check(&self, id: u64, stage: Stage) -> SectionCheck {
            let (key, foreign) = match id {
                OWN => (self.own, false),
                GHOST => (Key::CiId("ghost"), false),
                _ => {
                    let job = self.job(id).unwrap();
                    (job.key, job.foreign)
                },
            };
            let (name, kind) = match key {
                Key::CiId(ci_id) => (format!("Bencher Report ({ci_id})"), "c"),
                Key::Testbed(_) => ("Bencher Report (Project)".to_owned(), "t"),
            };
            let project = if foreign { OTHER_PROJECT } else { PROJECT };
            let report = if stage == Stage::Started {
                String::new()
            } else {
                report_uuid(id).to_string()
            };
            SectionCheck {
                id,
                name,
                conclusion: (stage == Stage::Done).then(|| "success".to_owned()),
                external_id: format!("bencher:{project}:{report}:{kind}"),
            }
        }

        fn body(&self, body: &Body) -> String {
            match body {
                Body::Group { head, records } => {
                    let records = records
                        .iter()
                        .map(|(id, stage)| self.check(*id, *stage).html())
                        .collect::<String>();
                    let head_sha = sha(if *head { HEAD_SHA } else { OLD_SHA });
                    format!(
                        "<h2>Bencher Report</h2>{records}{}",
                        group_tag(&slug(), &head_sha)
                    )
                },
                Body::Today => format!(
                    r#"<p>old</p><div id="bencher.dev/projects/{SLUG}/id/main/x/magic"></div>"#
                ),
                Body::OtherProject => group_tag(&"other".parse().unwrap(), &sha(HEAD_SHA)),
                Body::Plain => "LGTM".to_owned(),
            }
        }

        fn list(&self, round: usize) -> Vec<SectionCheck> {
            self.lists
                .get(round - 1)
                .or(self.lists.last())
                .into_iter()
                .flatten()
                .map(|(id, stage)| self.check(*id, *stage))
                .collect()
        }

        /// The report, unless its fetch fails in this round.
        fn fetch(&self, want: Want, round: usize) -> Option<ReportComment> {
            let job = self
                .jobs
                .iter()
                .find(|job| report_uuid(job.id) == want.report)?;
            let fails = job.fails[usize::from(!want.pending)];
            let testbed = match job.key {
                Key::Testbed(testbed) => testbed,
                Key::CiId(_) => "x",
            };
            (round > usize::from(fails)).then(|| report_comment(want.report, testbed))
        }

        /// The `--ci-id` or tag ID that keys a section.
        fn section_key(key: Key) -> SectionKey {
            match key {
                Key::CiId(ci_id) => SectionKey::CiId(ci_id.to_owned()),
                Key::Testbed(testbed) => SectionKey::Tag(format!("main/{testbed}/magic")),
            }
        }

        /// The other sections a write holds once the pull request settles:
        /// the newest check run of each key of the Project, at the stage it ends at.
        /// `None` when a newer check run than the writer's holds its key.
        fn settled(&self) -> Option<BTreeMap<SectionKey, SectionCheck>> {
            newest(
                self,
                self.jobs
                    .iter()
                    .filter(|job| !job.foreign)
                    .filter(|job| matches!(job.key, Key::CiId(_)) || job.stage != Stage::Started)
                    .map(|job| (job.key, job.id, job.stage)),
            )
        }
    }

    /// The newest check run of each key, other than the writer's own,
    /// or `None` when a newer check run than the writer's holds its key.
    fn newest(
        world: &World,
        keyed: impl Iterator<Item = (Key, u64, Stage)>,
    ) -> Option<BTreeMap<SectionKey, SectionCheck>> {
        let mut sections: BTreeMap<SectionKey, (u64, Stage)> = BTreeMap::new();
        for (key, id, stage) in keyed {
            let section = sections
                .entry(World::section_key(key))
                .or_insert((id, stage));
            if id > section.0 {
                *section = (id, stage);
            }
        }
        let own = sections.remove(&World::section_key(world.own));
        if own.is_some_and(|(id, _)| id > OWN) {
            return None;
        }
        Some(
            sections
                .into_iter()
                .map(|(key, (id, stage))| (key, world.check(id, stage)))
                .collect(),
        )
    }

    fn slug() -> ProjectSlug {
        SLUG.parse().unwrap()
    }

    fn sha(sha: &str) -> GitHash {
        sha.parse().unwrap()
    }

    fn report_uuid(id: u64) -> ReportUuid {
        format!("00000000-0000-4000-8000-{id:012}").parse().unwrap()
    }

    fn report_comment(report: ReportUuid, testbed: &str) -> ReportComment {
        let json = serde_json::json!({
            "uuid": report,
            "project": {
                "uuid": PROJECT,
                "organization": PROJECT,
                "name": "Project",
                "slug": SLUG,
                "visibility": "public",
                "bmf_version": 0,
                "created": TIME,
                "modified": TIME
            },
            "branch": {
                "uuid": PROJECT,
                "project": PROJECT,
                "name": "main",
                "slug": "main",
                "head": { "uuid": PROJECT, "version": { "number": 1 }, "created": TIME },
                "created": TIME,
                "modified": TIME
            },
            "testbed": {
                "uuid": PROJECT,
                "project": PROJECT,
                "name": testbed,
                "slug": testbed,
                "created": TIME,
                "modified": TIME
            },
            "start_time": TIME,
            "end_time": TIME,
            "adapter": "magic",
            "results": [],
            "created": TIME
        });
        ReportComment::new(
            "http://localhost:3000/console".parse().unwrap(),
            serde_json::from_value(json).unwrap(),
            SubAdapter {
                build_time: false,
                file_size: false,
            },
            "cli".to_owned(),
        )
    }

    fn stage(check: &SectionCheck) -> Stage {
        if check.conclusion.is_some() {
            Stage::Done
        } else if check
            .external_id
            .split(':')
            .nth(2)
            .is_some_and(|report| !report.is_empty())
        {
            Stage::Pending
        } else {
            Stage::Started
        }
    }

    /// Run the write's rounds against `world`, checking each decision as it is made.
    fn drive(world: &World) -> Run {
        let slug = slug();
        let own_report = report_comment(report_uuid(OWN), OWN_TESTBED);
        let writer = Writer {
            project: PROJECT.parse().unwrap(),
            project_slug: &slug,
            head_sha: sha(HEAD_SHA),
            own: OwnSection {
                key: World::section_key(world.own),
                check: world.check(OWN, Stage::Done),
                report: &own_report,
            },
        };
        let mut comments = world
            .comments
            .iter()
            .map(|(id, body)| (*id, world.body(body)))
            .collect::<BTreeMap<_, _>>();
        let read = comments
            .iter()
            .map(|(id, body)| ((*id).into(), body.clone()))
            .collect();
        let mut state = State::new(world.list(1), Comments::new(read, &slug));
        let mut fetched = HashSet::new();
        let mut written = 0;
        let mut rendered = None;
        let mut rendered_without = HashSet::new();
        let mut round = 0;
        let end = 'write: loop {
            if !state.start_round() {
                break End::GaveUp;
            }
            round += 1;
            assert!(
                round <= MAX_ROUNDS,
                "a write that never settles stops after its rounds"
            );
            let settled = loop {
                let plan = state.plan(&writer);
                check_plan(world, &state, &plan, &fetched, &rendered_without);
                match plan {
                    Plan::Fetch(wants) => {
                        for want in wants {
                            let report = world.fetch(want, round);
                            if report.is_some() {
                                fetched.insert((want.report, want.pending));
                            }
                            state.fetched(want, report);
                        }
                    },
                    Plan::Stale => break 'write End::Stale,
                    Plan::Hold { settled } => {
                        state.mark_posted();
                        break settled;
                    },
                    Plan::Write(Sections { others, missing }) => {
                        let body = state.group(&writer, &others).html(false, MAX_LENGTH);
                        let id = state.comments().target_id().map_or(CREATED, |id| id.0);
                        comments.insert(id, body.clone());
                        rendered = Some(body.clone());
                        rendered_without.clone_from(&missing);
                        state.wrote(id.into(), body, missing);
                        written += 1;
                        break false;
                    },
                }
            };
            for old in state.take_old() {
                comments.remove(&old.0);
            }
            if settled {
                break End::Settled;
            }
            let target = state.comments().target_id().map(|id| id.0);
            if let (Some(id), Some(Some(body))) = (target, world.overwrites.get(round - 1)) {
                comments.insert(id, world.body(body));
            }
            if let Some(id) = target {
                state.read_back(id.into(), comments[&id].clone());
            }
            state.relist(world.list(round + 1));
        };
        Run {
            end,
            writes: written,
            target: state.comments().target_id().map(|id| id.0),
            comments,
            rendered,
        }
    }

    /// A decision against what the writer read: the list, and the records of the comment for the
    /// head SHA. A `t` section's key needs its report in the state of its check, once fetched.
    fn check_plan(
        world: &World,
        state: &State,
        plan: &Plan,
        fetched: &HashSet<(ReportUuid, bool)>,
        rendered_without: &HashSet<(ReportUuid, bool)>,
    ) {
        if let Plan::Fetch(_) = plan {
            return;
        }
        let mut records = state.comments.records(&slug(), &sha(HEAD_SHA));
        let mut read: BTreeMap<u64, Stage> = BTreeMap::new();
        for check in state.listed.iter().chain(&records) {
            if world.job(check.id).is_some_and(|job| !job.foreign) {
                let seen = stage(check);
                read.entry(check.id)
                    .and_modify(|newest| *newest = (*newest).max(seen))
                    .or_insert(seen);
            }
        }
        let keyed = read.iter().filter_map(|(id, stage)| {
            let key = world.job(*id)?.key;
            let known = match key {
                Key::CiId(_) => true,
                Key::Testbed(_) => {
                    *stage != Stage::Started
                        && fetched.contains(&(report_uuid(*id), *stage == Stage::Pending))
                },
            };
            known.then_some((key, *id, *stage))
        });
        let expected = newest(world, keyed);
        assert_eq!(
            matches!(plan, Plan::Stale),
            expected.is_none(),
            "a write is stale exactly when a newer check run holds its key: {world:?}"
        );
        let Some(expected) = expected else {
            return;
        };
        let mut held = expected
            .values()
            .cloned()
            .chain([world.check(OWN, Stage::Done)])
            .collect::<Vec<_>>();
        held.sort_by_key(|check| check.id);
        records.sort_by_key(|check| check.id);
        match plan {
            Plan::Write(Sections { others, .. }) => {
                assert_eq!(
                    *others, expected,
                    "a write holds the newest check run of each key, at the furthest stage read: {world:?}"
                );
                assert!(
                    records != held
                        || rendered_without
                            .iter()
                            .any(|report| fetched.contains(report)),
                    "a comment that holds every section is written again only to render a report its last write lacked: {world:?}"
                );
            },
            Plan::Hold { settled } => {
                assert_eq!(
                    records, held,
                    "only a comment that holds every section is held: {world:?}"
                );
                if *settled {
                    for check in held.iter().filter(|check| stage(check) != Stage::Started) {
                        if check.id != OWN {
                            assert!(
                                fetched.contains(&(
                                    report_uuid(check.id),
                                    stage(check) == Stage::Pending
                                )),
                                "a write settles only once every report is fetched in the state of its check: {world:?}"
                            );
                        }
                    }
                }
            },
            Plan::Fetch(_) | Plan::Stale => {},
        }
    }

    /// The stages a check run passes through on its way to `stage`.
    fn up_to(stage: Stage) -> Vec<Stage> {
        [Stage::Started, Stage::Pending, Stage::Done]
            .into_iter()
            .filter(|earlier| *earlier <= stage)
            .collect()
    }

    /// Some of `jobs`, each at a stage no further than it ends at, and maybe the writer's own.
    #[hegel::composite]
    fn some_of(tc: &TestCase, jobs: Vec<Job>) -> Vec<(u64, Stage)> {
        let mut checks = Vec::new();
        if tc.draw_named("own", gs::booleans()) {
            checks.push((OWN, Stage::Done));
        }
        for job in jobs {
            if tc.draw_named("shown", gs::booleans()) {
                checks.push((
                    job.id,
                    tc.draw_named("stage", gs::sampled_from(up_to(job.stage))),
                ));
            }
        }
        checks
    }

    /// A pull request with up to four other jobs. One that `settles` lists every job as it ends,
    /// and stops changing after the second round: other jobs stop writing the comment, and every
    /// report can be fetched.
    #[hegel::composite]
    fn world(tc: &TestCase, settles: bool) -> World {
        let own = tc.draw_named(
            "own",
            gs::sampled_from(vec![Key::CiId("own"), Key::Testbed(OWN_TESTBED)]),
        );
        let ids = tc.draw_named(
            "ids",
            gs::vecs(
                gs::integers::<u64>()
                    .min_value(1)
                    .max_value(199)
                    .filter(|id| *id != OWN),
            )
            .unique(true)
            .max_size(4),
        );
        let fails = if settles {
            vec![0, 1, 2]
        } else {
            vec![0, 1, 2, u8::MAX]
        };
        let mut jobs = Vec::new();
        for id in ids {
            let key = if tc.draw_named("ci_id", gs::booleans()) {
                Key::CiId(tc.draw_named("name", gs::sampled_from(CI_IDS.to_vec())))
            } else {
                Key::Testbed(tc.draw_named("testbed", gs::sampled_from(TESTBEDS.to_vec())))
            };
            jobs.push(Job {
                id,
                key,
                stage: tc.draw_named(
                    "stage",
                    gs::sampled_from(vec![Stage::Started, Stage::Pending, Stage::Done]),
                ),
                foreign: tc.draw_named("foreign", gs::weighted_booleans(0.1)),
                fails: [
                    tc.draw_named("fails", gs::sampled_from(fails.clone())),
                    tc.draw_named("fails", gs::sampled_from(fails.clone())),
                ],
            });
        }
        let mut comments = Vec::new();
        match tc.draw_named("group", gs::integers::<u8>().max_value(2)) {
            0 => {},
            way => {
                let mut records = tc.draw_named("records", some_of(jobs.clone()));
                let head = way == 1;
                if !head {
                    records.push((GHOST, Stage::Done));
                }
                comments.push((GROUP, Body::Group { head, records }));
            },
        }
        for (id, body) in [
            (2, Body::Today),
            (7, Body::Today),
            (8, Body::Plain),
            (9, Body::OtherProject),
        ] {
            if tc.draw_named("comment", gs::booleans()) {
                comments.push((id, body));
            }
        }
        let mut lists = Vec::new();
        if settles {
            lists.push(jobs.iter().map(|job| (job.id, job.stage)).collect());
        } else {
            for _ in 0..tc.draw_named("lists", gs::integers::<usize>().min_value(1).max_value(3)) {
                lists.push(tc.draw_named("list", some_of(jobs.clone())));
            }
        }
        let mut overwrites = Vec::new();
        for _ in 0..tc.draw_named("overwrites", gs::integers::<usize>().max_value(2)) {
            overwrites.push(
                match tc.draw_named("overwrite", gs::integers::<u8>().max_value(2)) {
                    0 => None,
                    1 => Some(Body::Group {
                        head: true,
                        records: tc.draw_named("records", some_of(jobs.clone())),
                    }),
                    _ => Some(Body::Group {
                        head: false,
                        records: vec![(GHOST, Stage::Done)],
                    }),
                },
            );
        }
        World {
            own,
            jobs,
            comments,
            lists,
            overwrites,
        }
    }

    fn job(id: u64, key: Key, stage: Stage) -> Job {
        Job {
            id,
            key,
            stage,
            foreign: false,
            fails: [0, 0],
        }
    }

    fn head(records: Vec<(u64, Stage)>) -> Body {
        Body::Group {
            head: true,
            records,
        }
    }

    fn old(records: Vec<(u64, Stage)>) -> Body {
        Body::Group {
            head: false,
            records,
        }
    }

    /// The writer, keyed by its Testbed, with `jobs` listed as they end.
    fn listed(jobs: Vec<Job>) -> World {
        World {
            own: Key::Testbed(OWN_TESTBED),
            lists: vec![jobs.iter().map(|job| (job.id, job.stage)).collect()],
            jobs,
            comments: Vec::new(),
            overwrites: Vec::new(),
        }
    }

    fn w() -> Job {
        job(40, Key::CiId("w"), Stage::Done)
    }

    /// A `t` section of another Testbed.
    fn other_testbed() -> Job {
        job(50, Key::Testbed("x"), Stage::Done)
    }

    /// A comment holding a section in an older stage than the list's is written.
    fn held_in_an_older_stage() -> World {
        World {
            comments: vec![(GROUP, head(vec![(OWN, Stage::Done), (40, Stage::Started)]))],
            ..listed(vec![w()])
        }
    }

    /// A list that is late moves no section back to an earlier stage, nor drops one it omits.
    fn late_list() -> World {
        let b = job(40, Key::CiId("b"), Stage::Done);
        let c = job(41, Key::CiId("c"), Stage::Done);
        World {
            comments: vec![
                (2, Body::Today),
                (3, head(vec![(40, Stage::Done), (41, Stage::Done)])),
            ],
            lists: vec![vec![(40, Stage::Started)]],
            ..listed(vec![b, c])
        }
    }

    /// The records of a comment for an older head SHA are not read.
    fn older_push() -> World {
        World {
            comments: vec![(3, old(vec![(GHOST, Stage::Done)]))],
            ..listed(Vec::new())
        }
    }

    /// An older check run of the writer's key is not a section, nor makes the writer stale.
    fn older_rerun() -> World {
        World {
            own: Key::CiId("suite"),
            ..listed(vec![job(60, Key::CiId("suite"), Stage::Done)])
        }
    }

    /// A newer check run of the writer's key makes the writer stale.
    fn newer_rerun() -> World {
        World {
            own: Key::CiId("suite"),
            ..listed(vec![job(160, Key::CiId("suite"), Stage::Started)])
        }
    }

    /// Two jobs without `--ci-id` share a check name, and the list holds the writer's own check.
    fn two_testbeds() -> World {
        World {
            lists: vec![vec![(OWN, Stage::Done), (50, Stage::Done)]],
            ..listed(vec![other_testbed()])
        }
    }

    /// A check run that the second list adds is written in the next round.
    fn listed_late() -> World {
        let other = job(40, Key::CiId("other"), Stage::Done);
        World {
            lists: vec![Vec::new(), vec![(40, Stage::Done)]],
            ..listed(vec![other])
        }
    }

    /// Today's comments of the Project among another Project's and a person's.
    fn today_s_among_others() -> Vec<(u64, Body)> {
        vec![
            (3, Body::Today),
            (5, Body::Today),
            (6, Body::Today),
            (8, Body::Plain),
            (9, Body::OtherProject),
        ]
    }

    /// Today's comment with a lower ID than the group comment's.
    fn today_s_below_the_group() -> Vec<(u64, Body)> {
        vec![(2, Body::Today), (3, head(Vec::new()))]
    }

    /// A comment that holds every section is not written again, and today's comment beside it goes.
    fn already_held() -> World {
        World {
            comments: vec![
                (3, head(vec![(OWN, Stage::Done), (40, Stage::Done)])),
                (5, Body::Today),
            ],
            ..listed(vec![w()])
        }
    }

    /// Another job writes the comment without the writer's section while it waits.
    fn overwritten_without_its_own_section() -> World {
        World {
            overwrites: vec![Some(head(vec![(40, Stage::Done)]))],
            ..listed(vec![w()])
        }
    }

    /// A job of an older head SHA writes the comment while the writer waits.
    fn overwritten_by_an_older_sha() -> World {
        World {
            overwrites: vec![Some(old(vec![(GHOST, Stage::Done)]))],
            ..listed(Vec::new())
        }
    }

    /// A check run that only the comment holds, never the list, stays.
    fn recorded_but_never_listed() -> World {
        let x = job(41, Key::CiId("x"), Stage::Done);
        let y = job(42, Key::CiId("y"), Stage::Done);
        World {
            lists: vec![
                vec![(40, Stage::Done)],
                vec![(40, Stage::Done), (42, Stage::Done)],
            ],
            overwrites: vec![Some(head(vec![
                (40, Stage::Done),
                (41, Stage::Done),
                (OWN, Stage::Done),
            ]))],
            ..listed(vec![w(), x, y])
        }
    }

    /// A comment that holds what the writer can render waits for a report that failed.
    fn held_while_a_report_fails() -> World {
        World {
            comments: vec![(3, head(vec![(OWN, Stage::Done)]))],
            ..listed(vec![Job {
                fails: [0, 1],
                ..other_testbed()
            }])
        }
    }

    /// A `t` section whose report fails once is written in the next round.
    fn t_report_fails_once() -> World {
        listed(vec![Job {
            fails: [0, 1],
            ..other_testbed()
        }])
    }

    /// A `c` section whose report fails once is rendered with it in the next round.
    fn c_report_fails_once() -> World {
        listed(vec![Job {
            fails: [0, 1],
            ..w()
        }])
    }

    /// A pending section whose report fails once is rendered with it in the next round.
    fn pending_report_fails_once() -> World {
        listed(vec![Job {
            fails: [1, 0],
            ..job(41, Key::CiId("x"), Stage::Pending)
        }])
    }

    /// A comment for an older head SHA that holds exactly the writer's records is written.
    fn older_sha_with_the_same_records() -> World {
        World {
            comments: vec![(3, old(vec![(OWN, Stage::Done)]))],
            ..listed(Vec::new())
        }
    }

    /// A report fetched while its check was pending does not stand for the completed check's.
    fn done_report_never_comes() -> World {
        World {
            lists: vec![vec![(41, Stage::Pending)], vec![(41, Stage::Done)]],
            ..listed(vec![Job {
                fails: [0, u8::MAX],
                ..job(41, Key::CiId("x"), Stage::Done)
            }])
        }
    }

    // Kills a merge that lets a list move a section back, drops a section the comment holds,
    // reads another head SHA's records or another Project's checks, keeps an older check run of a
    // key, or misses a newer check run of the writer's key; and a held comment that does not hold
    // every section, or that settles without a report.
    #[hegel::test]
    #[hegel::explicit_test_case(world = held_in_an_older_stage())]
    #[hegel::explicit_test_case(world = late_list())]
    #[hegel::explicit_test_case(world = older_push())]
    #[hegel::explicit_test_case(world = older_rerun())]
    #[hegel::explicit_test_case(world = newer_rerun())]
    #[hegel::explicit_test_case(world = done_report_never_comes())]
    fn property_each_round_keeps_the_newest_check_run_of_each_key(tc: TestCase) {
        let world = tc.draw(world(false));
        drive(&world);
    }

    // Kills a write that stops before the pull request settles, or that settles on a comment that
    // lacks a section, a render that lacks a report, another head SHA's tag, or today's comment.
    #[hegel::test]
    #[hegel::explicit_test_case(world = two_testbeds())]
    #[hegel::explicit_test_case(world = listed_late())]
    #[hegel::explicit_test_case(world = already_held())]
    #[hegel::explicit_test_case(world = overwritten_without_its_own_section())]
    #[hegel::explicit_test_case(world = overwritten_by_an_older_sha())]
    #[hegel::explicit_test_case(world = recorded_but_never_listed())]
    #[hegel::explicit_test_case(world = held_while_a_report_fails())]
    #[hegel::explicit_test_case(world = t_report_fails_once())]
    #[hegel::explicit_test_case(world = c_report_fails_once())]
    #[hegel::explicit_test_case(world = pending_report_fails_once())]
    #[hegel::explicit_test_case(world = older_sha_with_the_same_records())]
    fn property_a_write_settles_on_the_newest_check_run_of_each_key(tc: TestCase) {
        let world = tc.draw(world(true));
        let run = drive(&world);
        let Some(settled) = world.settled() else {
            assert_eq!(run.end, End::Stale, "{world:?}");
            return;
        };
        assert_eq!(run.end, End::Settled, "{world:?}");
        let body = &run.comments[&run.target.unwrap()];
        assert!(
            body.ends_with(&group_tag(&slug(), &sha(HEAD_SHA))),
            "{world:?}: {body}"
        );
        let mut held = settled
            .into_values()
            .chain([world.check(OWN, Stage::Done)])
            .collect::<Vec<_>>();
        held.sort_by_key(|check| check.id);
        let mut records = SectionCheck::parse_all(body);
        records.sort_by_key(|check| check.id);
        assert_eq!(records, held, "{world:?}");
        // A comment another job wrote is held for its records; one this job wrote renders every report.
        let rendered = run.rendered.as_ref() == Some(body);
        for check in held
            .iter()
            .filter(|check| rendered && stage(check) != Stage::Started)
        {
            let report = report_uuid(check.id);
            assert!(
                body.contains(&format!("/reports/{report}")),
                "{world:?}: {body}"
            );
        }
        // Today's comments are taken over or deleted.
        for (id, comment) in &world.comments {
            if let Body::Today = comment {
                assert!(
                    run.target == Some(*id) || !run.comments.contains_key(id),
                    "{world:?}"
                );
            }
        }
        let quiet = world.comments.iter().any(|(_, comment)| {
            matches!(comment, Body::Group { head: true, records } if {
                let mut records = records.iter().map(|(id, stage)| world.check(*id, *stage)).collect::<Vec<_>>();
                records.sort_by_key(|check| check.id);
                records == held
            })
        }) && world.lists.iter().all(|list| *list == world.lists[world.lists.len() - 1])
            && world.overwrites.iter().all(Option::is_none)
            && world.jobs.iter().all(|job| job.fails == [0, 0]);
        if quiet {
            assert_eq!(
                run.writes, 0,
                "a comment that holds every section is not written: {world:?}"
            );
        }
    }

    // Kills a write that never stops, and one that settles while a report has not been fetched in
    // the state of its check.
    #[hegel::test]
    fn property_a_report_that_never_comes_never_settles(tc: TestCase) {
        let mut world = tc.draw(world(true));
        let pending = tc.draw(gs::booleans());
        let stage = if pending { Stage::Pending } else { Stage::Done };
        world.jobs.push(Job {
            fails: if pending { [u8::MAX, 0] } else { [0, u8::MAX] },
            ..job(NEVER_ID, Key::CiId("never"), stage)
        });
        for list in &mut world.lists {
            list.push((NEVER_ID, stage));
        }
        assert_ne!(drive(&world).end, End::Settled, "{world:?}");
    }

    // Kills a target other than the lowest group comment, else the lowest of today's comments,
    // a comment of another Project or without a tag taken for either, and an old comment deleted
    // twice or after the group write took it over.
    #[hegel::test]
    #[hegel::explicit_test_case(comments = today_s_among_others())]
    #[hegel::explicit_test_case(comments = today_s_below_the_group())]
    fn property_the_target_is_the_lowest_group_comment_else_today_s(tc: TestCase) {
        let comments = tc.draw(
            gs::vecs(gs::tuples!(
                gs::integers::<u64>().min_value(1).max_value(20),
                gs::sampled_from(vec![
                    head(Vec::new()),
                    old(Vec::new()),
                    Body::Today,
                    Body::OtherProject,
                    Body::Plain,
                ])
            ))
            .unique_by(|(id, _)| *id),
        );
        let world = listed(Vec::new());
        let read = comments
            .iter()
            .map(|(id, body)| ((*id).into(), world.body(body)))
            .collect();
        let mut state = State::new(Vec::new(), Comments::new(read, &slug()));
        let group = comments
            .iter()
            .filter(|(_, body)| matches!(body, Body::Group { .. }))
            .map(|(id, _)| *id)
            .min();
        let mut today = comments
            .iter()
            .filter(|(_, body)| matches!(body, Body::Today))
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        today.sort_unstable();
        let target = group.or(today.first().copied());
        assert_eq!(state.comments().group().map(|(id, _)| id.0), group);
        assert_eq!(state.comments().target_id().map(|id| id.0), target);
        if let Some(target) = target {
            state.wrote(target.into(), String::new(), HashSet::new());
        }
        let old = state
            .take_old()
            .into_iter()
            .map(|id| id.0)
            .collect::<Vec<_>>();
        today.retain(|id| Some(*id) != target);
        assert_eq!(old, today);
        assert_eq!(state.take_old(), []);
    }

    // Kills a fetched report kept in another state than its check's, so a pending section renders
    // as a finished job without benchmarks.
    #[test]
    fn a_pending_section_renders_its_report_as_pending() {
        let world = listed(vec![job(41, Key::CiId("detached"), Stage::Pending)]);
        let body = drive(&world).rendered.unwrap();
        assert!(body.contains(PENDING_NOTICE), "{body}");
    }

    // Kills a `t` section labeled as if keyed by `--ci-id`: without one, a row's label is its
    // number alone.
    #[test]
    fn sections_without_a_ci_id_are_labeled_by_number_alone() {
        let body = drive(&two_testbeds()).rendered.unwrap();
        for label in [">1</a></td>", ">2</a></td>"] {
            assert!(body.contains(label), "{label}: {body}");
        }
    }
}
