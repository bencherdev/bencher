import * as hegel from "@hegeldev/hegel";
import * as gs from "@hegeldev/hegel/generators";
import { expect, test } from "vitest";
import { type ListSearch, decodeSearch, encodeSearch } from "./search";

const searches = gs.composite(
	(tc): ListSearch => ({
		archived: tc.draw(gs.booleans()),
		sort: tc.draw(gs.sampledFrom(["name", "created", "last_used"] as const)),
		direction: tc.draw(gs.sampledFrom(["asc", "desc"] as const)),
		search: tc.draw(gs.text({ codec: "utf-8" }).map((typed) => typed.trim())),
	}),
);

// Kills a sort, a direction, or a search text that a dimension's list loses
// when its link is opened again.
test("property_a_dimension_list_link_gives_back_its_search", () =>
	new hegel.Hegel((tc) => {
		const search = tc.draw(searches, "search");
		expect(decodeSearch(new URLSearchParams(encodeSearch(search)))).toEqual(
			search,
		);
	})
		.example({
			archived: true,
			sort: "name",
			direction: "desc",
			search: "100% of a+b&c=d, é漢🦀",
		})
		.example({
			archived: false,
			sort: "last_used",
			direction: "asc",
			search: "",
		})
		.example({
			archived: false,
			sort: "created",
			direction: "desc",
			search: "a b",
		})
		.runSync());
