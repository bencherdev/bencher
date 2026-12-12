import { randomUUID } from "node:crypto";
import { DatabaseSync } from "node:sqlite";
import type { APIRequestContext } from "@playwright/test";
import { createProject, send } from "./api";
import { whileBusy } from "./busy";
import { seed } from "./fixtures";

const DAY = 86_400;
/** The seed's frozen clock, in seconds. */
const NOW = Date.parse(seed.now) / 1_000;
const REPORTS = 8;
/** Each benchmark's latency before and after the version it steps at, if it steps. */
const LINES = {
	sha256: { before: 100, after: 130, at: 5 },
	blake3: { before: 50, after: 60, at: 6 },
	xxh3: { before: 20, after: 20, at: 0 },
	crc32c: { before: 10, after: 10, at: 0 },
} as const;
type Benchmark = keyof typeof LINES;

/** The stored value of each status a user sees. */
const STATUS = {
	active: 0,
	dismissed: 1,
	silenced: 10,
	withdrawn: 11,
} as const;

/** A version's hash, whose short form tells it apart: version 5's starts `05a1c0d`. */
export const hashOf = (version: number) =>
	`${version.toString(16).padStart(2, "0")}a1c0de${"0".repeat(32)}`;
/** When the report of a version started, a day apart, the newest a day before the frozen clock. */
const startOf = (version: number) => NOW - (REPORTS - version) * DAY;

/**
 * A project of its own whose latency on `main` steps, with a changepoint in
 * every status a user sees: sha256 active at version 5, blake3 active at
 * version 6 having moved from version 5, xxh3 dismissed at version 4 and
 * withdrawn at version 7 with no successor, and crc32c silenced at version 3.
 * sha256 runs version 7 three times, at 130, 121, and 120 ns, so its median
 * there, 121 ns, is neither its first value, its last, nor its mean.
 * No API writes a changepoint, which only the detector confirms, so each is
 * written into the API's database as the detector leaves it, once the reports
 * are in and the threshold holds its changepoint model.
 */
export const createChangepoints = async (request: APIRequestContext) => {
	const project = await createProject(request);
	const post = (path: string, body: unknown) =>
		send(
			request,
			"POST",
			`/v0/projects/${project.slug}/${path}`,
			seed.member.key,
			body,
		);
	// A project's first version is number 0.
	for (let version = 0; version < REPORTS; version += 1) {
		const start = startOf(version);
		const results = Object.fromEntries(
			Object.entries(LINES).map(([benchmark, { before, after, at }]) => [
				benchmark,
				[
					{
						parameters: { n: 0 },
						measures: {
							latency: { value: at > 0 && version >= at ? after : before },
						},
					},
				],
			]),
		);
		await post("reports", {
			branch: "main",
			hash: hashOf(version),
			testbed: "ubuntu-latest",
			start_time: new Date(start * 1_000).toISOString(),
			end_time: new Date((start + 60) * 1_000).toISOString(),
			results: [JSON.stringify(results)],
			settings: { adapter: "json" },
		});
	}
	for (const [minutes, value] of [
		[10, 121],
		[20, 120],
	] as const) {
		const start = startOf(7) + minutes * 60;
		await post("reports", {
			branch: "main",
			hash: hashOf(7),
			testbed: "ubuntu-latest",
			start_time: new Date(start * 1_000).toISOString(),
			end_time: new Date((start + 60) * 1_000).toISOString(),
			results: [
				JSON.stringify({
					sha256: [{ parameters: { n: 0 }, measures: { latency: { value } } }],
				}),
			],
			settings: { adapter: "json" },
		});
	}
	await post("thresholds", {
		branch: "main",
		testbed: "ubuntu-latest",
		measure: "latency",
		test: "t_test",
		upper_boundary: 0.99,
		changepoint_model: {
			test: "changepoint",
			max_sample_size: 64,
			upper_boundary: 0.05,
			significance: 0.001,
		},
	});

	const moved = randomUUID();
	const changepoints = {
		sha256: write(project.uuid, "sha256", 5, "active"),
		moved: write(project.uuid, "blake3", 5, "withdrawn", { uuid: moved }),
		blake3: write(project.uuid, "blake3", 6, "active", { supersedes: moved }),
		dismissed: write(project.uuid, "xxh3", 4, "dismissed"),
		silenced: write(project.uuid, "crc32c", 3, "silenced"),
		withdrawn: write(project.uuid, "xxh3", 7, "withdrawn"),
	};
	return { project, changepoints };
};

/**
 * One changepoint on `benchmark` at `version`, found by the scan of the next
 * report and confirmed by the scan of the report after, and its two scans.
 */
const write = (
	project: string,
	benchmark: Benchmark,
	version: number,
	status: keyof typeof STATUS,
	{
		uuid = randomUUID(),
		supersedes,
	}: { uuid?: string; supersedes?: string } = {},
) => {
	const { before, after } = LINES[benchmark];
	const shift = after === before ? 0.1 * before : after - before;
	const found = startOf(version) + DAY + 120;
	const confirmed = found + DAY;
	const modified = status === "active" ? confirmed : confirmed + DAY / 2;
	const db = new DatabaseSync(seed.db);
	try {
		db.exec("PRAGMA busy_timeout = 10000");
		db.exec("PRAGMA synchronous = OFF");
		whileBusy(() => {
			db.exec("BEGIN IMMEDIATE");
			try {
				const { changes } = db
					.prepare(
						`INSERT INTO changepoint (uuid, project_id, head_id, testbed_id, spec_id, benchmark_id,
					variant_id, measure_id, metric, version_id, threshold_id, model_id, mean_before, mean_after,
					stddev_before, stddev_after, pvalue, tstatistic, degrees_of_freedom, status, supersedes_id,
					created, modified)
					SELECT ?, project.id, branch.head_id, testbed.id, NULL, benchmark.id, variant.id, measure.id,
					'value', version.id, threshold.id, threshold.changepoint_model_id, ?, ?, ?, ?, ?, ?, ?, ?,
					(SELECT id FROM changepoint WHERE uuid = ?), ?, ?
					FROM project
					JOIN branch ON branch.project_id = project.id AND branch.slug = 'main'
					JOIN testbed ON testbed.project_id = project.id AND testbed.slug = 'ubuntu-latest'
					JOIN benchmark ON benchmark.project_id = project.id AND benchmark.slug = ?
					JOIN variant ON variant.id = (SELECT variant_id FROM report_benchmark
						WHERE report_benchmark.benchmark_id = benchmark.id LIMIT 1)
					JOIN measure ON measure.project_id = project.id AND measure.slug = 'latency'
					JOIN version ON version.project_id = project.id AND version.number = ?
					JOIN threshold ON threshold.branch_id = branch.id AND threshold.testbed_id = testbed.id
						AND threshold.measure_id = measure.id
					WHERE project.uuid = ?`,
					)
					.run(
						uuid,
						before,
						before + shift,
						before / 100,
						before / 100,
						0.000_01,
						-shift,
						REPORTS - 2,
						STATUS[status],
						supersedes ?? null,
						found,
						modified,
						benchmark,
						version,
						project,
					);
				if (changes !== 1) {
					throw new Error(
						`No line of ${benchmark} at version ${version} to write a changepoint on`,
					);
				}
				const scan = db.prepare(
					`INSERT INTO changepoint_scan (changepoint_id, mean_before, mean_after, stddev_before,
					stddev_after, pvalue, tstatistic, degrees_of_freedom, points_hash, created)
					SELECT id, mean_before, mean_after, stddev_before, stddev_after, pvalue, tstatistic,
					degrees_of_freedom, ?, ? FROM changepoint WHERE uuid = ?`,
				);
				scan.run(found, found, uuid);
				scan.run(confirmed, confirmed, uuid);
				db.exec("COMMIT");
			} catch (error) {
				db.exec("ROLLBACK");
				throw error;
			}
		});
	} finally {
		db.close();
	}
	return uuid;
};
