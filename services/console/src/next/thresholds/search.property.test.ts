import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import { MAX_TIME, filters, ranges } from "../generators";
import {
	type AlertsWindow,
	type ThresholdView,
	type ThresholdsSearch,
	decodeSearch,
	decodeView,
	encodeSearch,
	encodeView,
} from "./search";

const UUID = "7b5d3f39-ec2c-4b46-9c55-1d0b6c2f5a10";

const windows = gs.oneOf<AlertsWindow>(
	gs.sampledFrom([7, 28, 92]).map((days) => ({ kind: "rolling", days })),
	ranges,
);

const searches = gs.composite(
	(tc): ThresholdsSearch => ({
		archived: tc.draw(gs.booleans()),
		...tc.draw(filters(["branch", "testbed", "measure"])),
		window: tc.draw(windows),
	}),
);

const views = gs.composite(
	(tc): ThresholdView => ({
		status: tc.draw(gs.sampledFrom(["active", "dismissed", "all"] as const)),
		window: tc.draw(windows),
	}),
);

const WIDEST = { kind: "custom", start: -MAX_TIME, end: MAX_TIME } as const;
const NARROWEST = { kind: "custom", start: MAX_TIME, end: MAX_TIME } as const;
const AROUND_1970 = { kind: "custom", start: -1, end: 0 } as const;

// Kills a status, a filter, or a window that the Thresholds list loses when its
// link is opened again.
test("property_a_thresholds_link_gives_back_its_search", () =>
	new hegel.Hegel((tc) => {
		const search = tc.draw(searches, "search");
		expect(decodeSearch(new URLSearchParams(encodeSearch(search)))).toEqual(
			search,
		);
	})
		.example({
			archived: true,
			branch: UUID,
			testbed: UUID,
			measure: UUID,
			window: WIDEST,
		})
		.example({ archived: false, window: NARROWEST })
		.example({ archived: false, window: AROUND_1970 })
		.example({ archived: false, window: { kind: "rolling", days: 7 } })
		.example({ archived: false, window: { kind: "rolling", days: 92 } })
		.runSync());

// Kills a status or a window that a threshold's page loses when its link is
// opened again.
test("property_a_threshold_link_gives_back_its_view", () =>
	new hegel.Hegel((tc) => {
		const view = tc.draw(views, "view");
		expect(decodeView(new URLSearchParams(encodeView(view)))).toEqual(view);
	})
		.example({ status: "active", window: WIDEST })
		.example({ status: "dismissed", window: NARROWEST })
		.example({ status: "active", window: AROUND_1970 })
		.example({ status: "all", window: { kind: "rolling", days: 7 } })
		.example({ status: "all", window: { kind: "rolling", days: 92 } })
		.runSync());
