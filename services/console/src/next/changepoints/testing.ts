import {
	ChangepointStatus,
	type JsonChangepoint,
	type JsonConsoleChangepoint,
	type JsonConsoleChangepointDetail,
	type JsonConsoleChangepoints,
	type JsonConsoleChangepointsCounts,
	ModelTest,
} from "../../types/bencher";
import { alertDetail, uuid } from "../alert/testing";

const DAY = 86_400_000;
/** When the seed's newest `main` report started: 2026-09-13T21:16:00Z. */
export const CONFIRMED = Date.UTC(2026, 8, 13, 21, 16);
const PROJECT = uuid(100);
export const THRESHOLD = uuid(101);

/** The line every changepoint here is on, as its row names it. */
export const NAME = "blake3 input=64KiB simd=avx2 threads=1 Latency";

const at = (ms: number) => new Date(ms).toISOString();

/** An active changepoint on blake3's latency at version 12, a step from 18 µs to 20 µs, unless `changepoint` says otherwise. */
export const changepointOf = (
	n: number,
	changepoint: Partial<JsonChangepoint> = {},
	version: { number: number; hash?: string } = {
		number: 12,
		hash: "9c1f2e4a0b",
	},
): JsonChangepoint => ({
	uuid: uuid(n),
	threshold: {
		uuid: THRESHOLD,
		project: PROJECT,
		branch: {
			uuid: uuid(20),
			project: PROJECT,
			name: "main",
			slug: "main",
			head: { uuid: uuid(21), version, created: at(CONFIRMED - 60 * DAY) },
			created: at(CONFIRMED - 60 * DAY),
			modified: at(CONFIRMED - 60 * DAY),
		},
		testbed: {
			uuid: uuid(22),
			project: PROJECT,
			name: "ubuntu-latest",
			slug: "ubuntu-latest",
			created: at(CONFIRMED - 60 * DAY),
			modified: at(CONFIRMED - 60 * DAY),
		},
		measure: {
			uuid: uuid(25),
			project: PROJECT,
			name: "Latency",
			slug: "latency",
			units: "nanoseconds (ns)",
			created: at(CONFIRMED - 60 * DAY),
			modified: at(CONFIRMED - 60 * DAY),
		},
		changepoint_model: {
			uuid: uuid(26),
			test: ModelTest.Changepoint,
			max_sample_size: 64,
			upper_boundary: 0.05,
			significance: 0.001,
			confirmations: 5,
			created: at(CONFIRMED - 30 * DAY),
		},
		created: at(CONFIRMED - 60 * DAY),
		modified: at(CONFIRMED - 30 * DAY),
	},
	benchmark: {
		uuid: uuid(23),
		project: PROJECT,
		name: "blake3",
		slug: "blake3",
		created: at(CONFIRMED - 60 * DAY),
		modified: at(CONFIRMED - 60 * DAY),
	},
	variant: {
		uuid: uuid(24),
		benchmark: uuid(23),
		parameters: { simd: "avx2", input: "64KiB", threads: 1 },
		created: at(CONFIRMED - 60 * DAY),
		modified: at(CONFIRMED - 60 * DAY),
	},
	metric: "value",
	mean_before: 18_000,
	mean_after: 19_800,
	stddev_before: 120,
	stddev_after: 150,
	pvalue: 0.000_012,
	tstatistic: -9.4,
	degrees_of_freedom: 62,
	percent_change: 10,
	status: ChangepointStatus.Active,
	created: at(CONFIRMED - 4 * DAY),
	modified: at(CONFIRMED),
	...changepoint,
});

/** A changepoint with when it was confirmed, the seed's newest report's time unless `confirmed` says otherwise. */
export const rowOf = (
	changepoint: JsonChangepoint,
	confirmed = CONFIRMED,
): JsonConsoleChangepoint => ({ changepoint, confirmed });

/** One batch of the list, counting its rows by their status unless `counts` says otherwise. */
export const changepointsOf = (
	rows: JsonConsoleChangepoint[],
	counts: Partial<JsonConsoleChangepointsCounts> = {},
): JsonConsoleChangepoints => {
	const counted = (status: ChangepointStatus) =>
		rows.filter(({ changepoint }) => changepoint.status === status).length;
	const all = {
		active: counted(ChangepointStatus.Active),
		dismissed: counted(ChangepointStatus.Dismissed),
		silenced: counted(ChangepointStatus.Silenced),
		withdrawn: counted(ChangepointStatus.Withdrawn),
		...counts,
	};
	return {
		total: rows.length,
		counts: all,
		read_time: CONFIRMED + DAY,
		changepoints: rows,
	};
};

/** The page of changepoint `n`, with its scans, over the alert page's plot of blake3, unless `detail` says otherwise. */
export const detailOf = (
	n: number,
	detail: Partial<JsonConsoleChangepointDetail> = {},
): JsonConsoleChangepointDetail => ({
	changepoint: rowOf(
		changepointOf(n, {
			scans: Array.from({ length: 5 }, (_, index) => ({
				mean_before: 18_000,
				mean_after: 19_800,
				stddev_before: 120,
				stddev_after: 150,
				pvalue: 0.000_012,
				degrees_of_freedom: 62,
				percent_change: 10,
				created: at(CONFIRMED - (4 - index) * DAY),
			})),
		}),
	),
	supersedes: [],
	perf: alertDetail().perf,
	...detail,
});
