import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import { MAX_DAYS, MAX_TIME, filters, windows } from "../generators";
import { type AlertsSearch, decodeSearch, encodeSearch } from "./search";

const UUID = "6f3c1a2e-0000-4000-8000-000000000001";

const searches = gs.composite(
	(tc): AlertsSearch => ({
		status: tc.draw(gs.sampledFrom(["active", "dismissed", "all"] as const)),
		...tc.draw(filters(["branch", "testbed", "measure"])),
		window: tc.draw(windows),
	}),
);

// Kills a status, a filter, or a window that the Alerts list loses when its
// link is opened again.
test("property_an_alerts_link_gives_back_its_search", () =>
	new hegel.Hegel((tc) => {
		const search = tc.draw(searches, "search");
		expect(decodeSearch(new URLSearchParams(encodeSearch(search)))).toEqual(
			search,
		);
	})
		.example({
			status: "all",
			branch: UUID,
			testbed: UUID,
			measure: UUID,
			window: { kind: "custom", start: -MAX_TIME, end: MAX_TIME },
		})
		.example({
			status: "active",
			window: { kind: "custom", start: MAX_TIME, end: MAX_TIME },
		})
		.example({
			status: "active",
			window: { kind: "custom", start: -1, end: 0 },
		})
		.example({
			status: "active",
			window: { kind: "rolling", days: MAX_DAYS },
		})
		.example({ status: "dismissed", window: { kind: "all" } })
		.runSync());
