import { describe, expect, test } from "vitest";
import {
	changepointsParams,
	decodeSearch,
	dismissAllFilter,
	encodeSearch,
	filterCount,
} from "./search";

const BRANCH = "00000000-0000-4000-8000-000000000001";
const MEASURE = "00000000-0000-4000-8000-000000000002";
const VERSION = "00000000-0000-4000-8000-000000000003";

describe("the Changepoints list's link", () => {
	// Kills a status a hand edit makes up read as a filter, a status left out
	// of the four a user sees, and a filter that is not a UUID sent on.
	test("reads each status a user sees and the dimension UUIDs, and nothing else", () => {
		expect(decodeSearch(new URLSearchParams())).toEqual({ status: "active" });
		for (const status of ["active", "dismissed", "silenced", "withdrawn"]) {
			expect(decodeSearch(new URLSearchParams({ status })).status).toBe(status);
		}
		expect(
			decodeSearch(new URLSearchParams({ status: "candidate" })).status,
		).toBe("active");
		expect(
			decodeSearch(
				new URLSearchParams({
					branch: BRANCH,
					testbed: "main",
					measure: MEASURE,
				}),
			),
		).toEqual({ status: "active", branch: BRANCH, measure: MEASURE });
	});

	// Kills a default written into the link, and a search that does not come
	// back as it went.
	test("writes only what differs from the default, and reads back what it wrote", () => {
		expect(encodeSearch({ status: "active" })).toBe("");
		const search = {
			status: "withdrawn",
			branch: BRANCH,
			measure: MEASURE,
		} as const;
		expect(decodeSearch(new URLSearchParams(encodeSearch(search)))).toEqual(
			search,
		);
	});
});

// Kills a batch asked for without its status, its filters, or its place.
test("a batch asks for its status, its filters, and its offset", () => {
	expect(
		new URLSearchParams(
			changepointsParams(
				{ status: "dismissed", branch: BRANCH },
				{ offset: 12, perPage: 24 },
			),
		),
	).toEqual(
		new URLSearchParams({
			status: "dismissed",
			branch: BRANCH,
			offset: "12",
			per_page: "24",
		}),
	);
});

// Kills a Dismiss all that reaches past the filters on screen, any status but
// active, or a changepoint confirmed after the list was read.
test("Dismiss all changes the active changepoints under the filters, up to when the list was read", () => {
	expect(
		dismissAllFilter(
			{ status: "dismissed", branch: BRANCH, measure: MEASURE },
			1_700_000_000_000,
		),
	).toEqual({
		status: "active",
		branch: BRANCH,
		measure: MEASURE,
		end_time: 1_700_000_000_000,
	});
});

// Kills a version the link carries that the list does not read, write, send,
// or count as a filter, or that Dismiss all reaches past.
test("a version in the link narrows the list, its batches, and Dismiss all", () => {
	const search = decodeSearch(
		new URLSearchParams({ version: VERSION, branch: BRANCH }),
	);
	expect(search).toEqual({
		status: "active",
		branch: BRANCH,
		version: VERSION,
	});
	expect(decodeSearch(new URLSearchParams({ version: "v12" }))).toEqual({
		status: "active",
	});
	expect(decodeSearch(new URLSearchParams(encodeSearch(search)))).toEqual(
		search,
	);
	expect(filterCount({ status: "active", version: VERSION })).toBe(1);
	expect(
		new URLSearchParams(
			changepointsParams(search, { offset: 0, perPage: 8 }),
		).get("version"),
	).toBe(VERSION);
	expect(dismissAllFilter(search, 1_700_000_000_000)).toEqual({
		status: "active",
		branch: BRANCH,
		version: VERSION,
		end_time: 1_700_000_000_000,
	});
});
