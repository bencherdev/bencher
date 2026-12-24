import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import { MAX_DAYS, MAX_TIME, optionally, windows } from "../generators";
import {
	ADAPTERS,
	type ReportsSearch,
	decodeSearch,
	encodeSearch,
} from "./search";

const MAX_NAME = 256;

const names = gs
	.text({ codec: "utf-8", minSize: 1, maxSize: MAX_NAME / 2 })
	.filter((name) => name === name.trim());

const searches = gs.composite(
	(tc): ReportsSearch => ({
		window: tc.draw(windows),
		...optionally(tc, "branch", names),
		...optionally(tc, "testbed", names),
		...optionally(tc, "adapter", gs.sampledFrom(ADAPTERS)),
		alerts: tc.draw(gs.booleans()),
	}),
);

// Kills a filter or a window that the Runs list loses when its link is opened again.
test("property_a_runs_link_gives_back_its_search", () =>
	new hegel.Hegel((tc) => {
		const search = tc.draw(searches, "search");
		expect(decodeSearch(new URLSearchParams(encodeSearch(search)))).toEqual(
			search,
		);
	})
		.example({
			window: { kind: "custom", start: 0, end: MAX_TIME },
			branch: "m".repeat(MAX_NAME),
			testbed: "100% of a+b&c=d, é漢🦀",
			adapter: "json",
			alerts: true,
		})
		.example({
			window: { kind: "custom", start: MAX_TIME, end: MAX_TIME },
			alerts: false,
		})
		.example({
			window: { kind: "rolling", days: 1 },
			branch: "412/merge",
			alerts: false,
		})
		.example({ window: { kind: "rolling", days: MAX_DAYS }, alerts: false })
		.example({ window: { kind: "all" }, alerts: false })
		.runSync());
