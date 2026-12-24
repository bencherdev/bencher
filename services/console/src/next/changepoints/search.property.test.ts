import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import { filters } from "../generators";
import { type ChangepointsSearch, decodeSearch, encodeSearch } from "./search";

const UUID = "00000000-0000-4000-8000-000000000001";

const searches = gs.composite(
	(tc): ChangepointsSearch => ({
		status: tc.draw(
			gs.sampledFrom(["active", "dismissed", "silenced", "withdrawn"] as const),
		),
		...tc.draw(filters(["branch", "testbed", "measure", "version"])),
	}),
);

// Kills a status, a filter, or a version that the Changepoints list loses when
// its link is opened again.
test("property_a_changepoints_link_gives_back_its_search", () =>
	new hegel.Hegel((tc) => {
		const search = tc.draw(searches, "search");
		expect(decodeSearch(new URLSearchParams(encodeSearch(search)))).toEqual(
			search,
		);
	})
		.example({
			status: "withdrawn",
			branch: UUID,
			testbed: UUID,
			measure: UUID,
			version: UUID,
		})
		.runSync());
