//! A migrated in-memory database for unit tests of the queries the endpoints build.

use std::ops::RangeInclusive;

use bencher_json::{
    BenchmarkUuid, BranchUuid, DateTime, JsonFormula, JsonPerfQuery, MeasureUuid, MetricName,
    ReportUuid, SpecUuid, TestbedUuid, project::console::JsonConsolePerfQuery,
};
use bencher_schema::{
    context::DbConnection,
    model::{
        organization::OrganizationId,
        project::{ProjectId, QueryProject},
    },
    run_migrations, schema,
};
use diesel::{
    Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _,
    connection::SimpleConnection as _,
};

/// Projects of one organization, made as a test asks for them.
pub struct Projects {
    organization: OrganizationId,
    made: u32,
}

impl Projects {
    /// A new database with one organization.
    pub fn new() -> (DbConnection, Self) {
        let mut conn = DbConnection::establish(":memory:").unwrap();
        run_migrations(&mut conn).unwrap();
        diesel::insert_into(schema::organization::table)
            .values((
                schema::organization::uuid.eq(uuid::Uuid::new_v4().to_string()),
                schema::organization::name.eq("Organization"),
                schema::organization::slug.eq("organization"),
                schema::organization::created.eq(DateTime::TEST),
                schema::organization::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .unwrap();
        let organization = schema::organization::table
            .select(schema::organization::id)
            .first(&mut conn)
            .unwrap();
        (
            conn,
            Self {
                organization,
                made: 0,
            },
        )
    }

    /// A new, empty project.
    pub fn project(&mut self, conn: &mut DbConnection) -> ProjectId {
        self.made += 1;
        let slug = format!("project-{}", self.made);
        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq(uuid::Uuid::new_v4().to_string()),
                schema::project::organization_id.eq(self.organization),
                schema::project::name.eq(&slug),
                schema::project::slug.eq(&slug),
                schema::project::visibility.eq(0),
                schema::project::created.eq(DateTime::TEST),
                schema::project::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        schema::project::table
            .filter(schema::project::slug.eq(&slug))
            .select(schema::project::id)
            .first(conn)
            .unwrap()
    }
}

/// A testbed of `project_id`.
pub fn testbed(
    conn: &mut DbConnection,
    project_id: ProjectId,
    uuid: &str,
    name: &str,
    slug: &str,
    archived: bool,
) {
    diesel::insert_into(schema::testbed::table)
        .values((
            schema::testbed::uuid.eq(uuid),
            schema::testbed::project_id.eq(project_id),
            schema::testbed::name.eq(name),
            schema::testbed::slug.eq(slug),
            schema::testbed::created.eq(DateTime::TEST),
            schema::testbed::modified.eq(DateTime::TEST),
            schema::testbed::archived.eq(archived.then_some(DateTime::TEST)),
        ))
        .execute(conn)
        .unwrap();
}

/// A project with one branch, testbed, benchmark, and measure, and the reports a test plots.
pub struct Plotted {
    pub conn: DbConnection,
    pub project: QueryProject,
    /// The query for the `value` of every variant of the first of each dimension.
    pub query: JsonConsolePerfQuery<JsonFormula>,
    /// How many of each it has, whose identifiers count up from 1. A branch has one head, of the
    /// same identifier.
    pub branches: i32,
    pub testbeds: i32,
    pub benchmarks: i32,
    pub measures: i32,
    pub reports: i32,
    pub thresholds: i32,
}

/// Where a report ran, by the identifiers of its dimensions, and which benchmark.
#[derive(Clone, Copy)]
pub struct On {
    pub branch: i32,
    pub testbed: i32,
    pub benchmark: i32,
}

impl On {
    pub const FIRST: Self = Self {
        branch: 1,
        testbed: 1,
        benchmark: 1,
    };
}

impl Plotted {
    pub fn new() -> Self {
        let (mut conn, mut projects) = Projects::new();
        let project_id = projects.project(&mut conn);
        let project = QueryProject::get(&mut conn, project_id).unwrap();
        let mut plotted = Self {
            conn,
            project,
            query: JsonConsolePerfQuery {
                perf: JsonPerfQuery {
                    branches: Vec::new(),
                    heads: vec![None],
                    testbeds: Vec::new(),
                    #[cfg(feature = "plus")]
                    specs: vec![None],
                    benchmarks: Vec::new(),
                    parameters: None,
                    measures: Vec::new(),
                    start_time: None,
                    end_time: None,
                },
                formulas: Vec::new(),
                metrics: Some(vec![MetricName::value()]),
            },
            branches: 0,
            testbeds: 0,
            benchmarks: 0,
            measures: 0,
            reports: 0,
            thresholds: 0,
        };
        let branch = plotted.branch();
        let testbed = plotted.testbed();
        let benchmark = plotted.benchmark();
        let measure = plotted.measure("latency");
        let JsonPerfQuery {
            branches,
            testbeds,
            benchmarks,
            measures,
            ..
        } = &mut plotted.query.perf;
        branches.push(branch);
        testbeds.push(testbed);
        benchmarks.push(benchmark);
        measures.push(measure);
        let formula = JsonFormula::of_measure(measure, None);
        plotted.query.formulas.push(formula);
        plotted
    }

    /// One more branch, with its head.
    pub fn branch(&mut self) -> BranchUuid {
        self.branches += 1;
        let id = self.branches;
        let uuid = BranchUuid::new();
        self.dimension("branch", id, &uuid.to_string());
        self.conn
            .batch_execute(&format!(
                "INSERT INTO head (id, uuid, branch_id, created) VALUES ({id}, '{head}', {id}, 0);
                UPDATE branch SET head_id = {id} WHERE id = {id};",
                head = uuid::Uuid::new_v4(),
            ))
            .unwrap();
        uuid
    }

    /// One more testbed.
    pub fn testbed(&mut self) -> TestbedUuid {
        self.testbeds += 1;
        let uuid = TestbedUuid::new();
        self.dimension("testbed", self.testbeds, &uuid.to_string());
        uuid
    }

    /// One more benchmark.
    pub fn benchmark(&mut self) -> BenchmarkUuid {
        self.benchmarks += 1;
        let uuid = BenchmarkUuid::new();
        self.dimension("benchmark", self.benchmarks, &uuid.to_string());
        uuid
    }

    /// One more measure, which no report has a value of by itself.
    pub fn measure(&mut self, name: &str) -> MeasureUuid {
        self.measures += 1;
        let uuid = MeasureUuid::new();
        self.conn
            .batch_execute(&format!(
                "INSERT INTO measure (id, uuid, project_id, name, slug, units, scale, created,
                    modified)
                VALUES ({id}, '{uuid}', {project_id}, '{name}', '{name}', 'units', '[]', 0, 0);",
                id = self.measures,
                project_id = self.project.id,
            ))
            .unwrap();
        uuid
    }

    fn dimension(&mut self, table: &str, id: i32, uuid: &str) {
        self.conn
            .batch_execute(&format!(
                "INSERT INTO {table} (id, uuid, project_id, name, slug, created, modified)
                VALUES ({id}, '{uuid}', {project_id}, '{table}-{id}', '{table}-{id}', 0, 0);",
                project_id = self.project.id,
            ))
            .unwrap();
    }

    /// One more threshold that checks every value reported from here on.
    pub fn threshold(&mut self) {
        self.thresholds += 1;
        let id = self.thresholds;
        self.conn
            .batch_execute(&format!(
                "INSERT INTO threshold (id, uuid, project_id, branch_id, testbed_id, measure_id,
                    metric, created, modified)
                VALUES ({id}, '{threshold}', {project_id}, 1, 1, 1, 'm{id}', 0, 0);
                INSERT INTO model (id, uuid, threshold_id, test, upper_boundary, created)
                VALUES ({id}, '{model}', {id}, 0, 0.99, 0);",
                threshold = uuid::Uuid::new_v4(),
                model = uuid::Uuid::new_v4(),
                project_id = self.project.id,
            ))
            .unwrap();
    }

    /// One more threshold on a branch and the first testbed that holds only a changepoint model, which
    /// watches the first variant, for the values reported before it.
    #[cfg(feature = "plus")]
    pub fn watch(&mut self, branch: i32) {
        self.thresholds += 1;
        let id = self.thresholds;
        self.conn
            .batch_execute(&format!(
                "INSERT INTO threshold (id, uuid, project_id, branch_id, testbed_id, parameters,
                    measure_id, created, modified)
                VALUES ({id}, '{threshold}', {project_id}, {branch}, 1,
                    jsonb('[{{\"size\":1}},{{\"size\":{other}}}]'), 1, 0, 0);
                INSERT INTO model (id, uuid, threshold_id, test, upper_boundary, created)
                VALUES ({id}, '{model}', {id}, 50, 0.05, 0);
                UPDATE threshold SET changepoint_model_id = {id} WHERE id = {id};",
                threshold = uuid::Uuid::new_v4(),
                model = uuid::Uuid::new_v4(),
                project_id = self.project.id,
                other = id + 1,
            ))
            .unwrap();
    }

    /// A report of the first benchmark on the first branch and testbed, as [`Self::report_on`].
    pub fn report(&mut self, seconds: i64, ran: &[(u32, u32)]) -> ReportUuid {
        self.report_on(On::FIRST, seconds, ran)
    }

    /// A report that ran and ended this many seconds in, with how many iterations each of its
    /// variants, `{"size":n}`, ran. A value is the seconds and the iteration as a fraction.
    pub fn report_on(&mut self, on: On, seconds: i64, ran: &[(u32, u32)]) -> ReportUuid {
        let On {
            branch, testbed, ..
        } = on;
        self.reports += 1;
        let id = self.reports;
        let report = ReportUuid::new();
        self.conn
            .batch_execute(&format!(
                "INSERT INTO version (id, uuid, project_id, number)
                VALUES ({id}, '{version}', {project_id}, {id});
                INSERT INTO head_version (head_id, version_id) VALUES ({branch}, {id});
                INSERT INTO report (id, uuid, project_id, head_id, version_id, testbed_id, adapter,
                    start_time, end_time, created)
                VALUES ({id}, '{report}', {project_id}, {branch}, {id}, {testbed}, 10, {seconds},
                    {seconds}, 0);",
                version = uuid::Uuid::new_v4(),
                project_id = self.project.id,
            ))
            .unwrap();
        let iterations = ran.iter().map(|(_, iterations)| *iterations).max();
        for iteration in 0..iterations.unwrap_or_default() {
            for (size, _) in ran.iter().filter(|(_, ran)| iteration < *ran) {
                self.value(id, on.benchmark, seconds, *size, iteration);
            }
        }
        report
    }

    fn value(&mut self, report_id: i32, benchmark: i32, seconds: i64, size: u32, iteration: u32) {
        let thresholds = self.thresholds;
        self.conn
            .batch_execute(&format!(
                "INSERT OR IGNORE INTO variant (uuid, benchmark_id, parameters, created, modified)
                VALUES ('{variant}', {benchmark}, jsonb('{{\"size\":{size}}}'), 0, 0);
                INSERT INTO report_benchmark (uuid, report_id, iteration, benchmark_id, variant_id)
                SELECT '{report_benchmark}', {report_id}, {iteration}, {benchmark}, id
                FROM variant
                WHERE benchmark_id = {benchmark} AND parameters = jsonb('{{\"size\":{size}}}');
                INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
                SELECT '{metric}', max(id), 1, 'value', {seconds} + {iteration} / 1000.0
                FROM report_benchmark;
                INSERT INTO boundary (uuid, metric_id, threshold_id, model_id, baseline)
                SELECT printf('%08x-0000-4000-8000-%012x', threshold.id, metric.id), metric.id,
                    threshold.id, threshold.id, 1.0
                FROM threshold, (SELECT max(id) AS id FROM metric) AS metric
                WHERE threshold.id <= {thresholds};",
                variant = uuid::Uuid::new_v4(),
                report_benchmark = uuid::Uuid::new_v4(),
                metric = uuid::Uuid::new_v4(),
            ))
            .unwrap();
    }

    /// One more spec, of this identifier, which some reports ran on.
    pub fn spec(&mut self, id: i32, reports: RangeInclusive<i32>) -> SpecUuid {
        let uuid = SpecUuid::new();
        self.conn
            .batch_execute(&format!(
                "INSERT INTO spec (id, uuid, name, slug, os, architecture, cpu, memory, disk,
                    network, created, modified)
                VALUES ({id}, '{uuid}', 'spec-{id}', 'spec-{id}', 'linux', 'x86_64', 1, 1, 1, 0, 0,
                    0);
                UPDATE report SET spec_id = {id} WHERE id BETWEEN {first} AND {last};",
                first = reports.start(),
                last = reports.end(),
            ))
            .unwrap();
        uuid
    }

    /// Give each result of some reports one more metric, of the measure of this identifier: its
    /// latency this many times over.
    pub fn also(&mut self, reports: RangeInclusive<i32>, measure: i32, name: &str, times: f64) {
        self.conn
            .batch_execute(&format!(
                "INSERT INTO metric (uuid, report_benchmark_id, measure_id, name, value)
                SELECT lower(hex(randomblob(16))), metric.report_benchmark_id, {measure}, '{name}',
                    metric.value * {times}
                FROM metric
                JOIN report_benchmark ON report_benchmark.id = metric.report_benchmark_id
                WHERE metric.measure_id = 1 AND metric.name = 'value'
                    AND report_benchmark.report_id BETWEEN {first} AND {last};",
                first = reports.start(),
                last = reports.end(),
            ))
            .unwrap();
    }

    /// An alert on every boundary of the last report, raised in the opposite order to the one that
    /// it ran in.
    pub fn alert(&mut self) {
        self.conn
            .batch_execute(&format!(
                "INSERT INTO alert (uuid, project_id, report_id, threshold_id, boundary_id,
                    boundary_limit, status, created, modified)
                SELECT printf('%08x-0000-4000-8001-%012x', 0, boundary.id), {project_id},
                    report_id, threshold_id, boundary.id, 1, 0, 0, 0
                FROM boundary
                JOIN metric ON metric.id = boundary.metric_id
                JOIN report_benchmark ON report_benchmark.id = metric.report_benchmark_id
                WHERE report_id = {report_id} ORDER BY boundary.id DESC;",
                project_id = self.project.id,
                report_id = self.reports,
            ))
            .unwrap();
    }
}
