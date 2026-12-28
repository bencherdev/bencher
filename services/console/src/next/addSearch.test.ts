import { describe, expect, test } from "vitest";
import { usersPath } from "./account/users";
import { type Api, addSearch } from "./api";
import { rowQuery } from "./dimensions/data";
import { DEFAULT_SEARCH, apiParams } from "./dimensions/search";
import { searchQuery } from "./explore/queries";

const searchOf = (text: string) => {
	const params = new URLSearchParams();
	addSearch(params, text);
	return params.get("search");
};

// Kills a search the API refuses for its length, a cut that counts characters and not bytes or that
// splits one, and a parameter for no text.
test("addSearch cuts a text to the bytes the API takes", () => {
	expect(searchOf("")).toBeNull();
	expect(searchOf("simd % _")).toBe("simd % _");
	for (const [character, fits] of [
		["a", 1024],
		["é", 512],
		["漢", 341],
		["🐇", 256],
	] as const) {
		const longest = character.repeat(fits);
		expect(searchOf(longest)).toBe(longest);
		expect(searchOf(longest + character)).toBe(longest);
	}
});

describe("a pasted text longer than any name", () => {
	const pasted = "a".repeat(2000);
	const cut = "a".repeat(1024);

	// Kills a list, a row, or an Explore menu that sends the text whole. The filter menus have
	// tests of their own.
	test("is cut in every request that carries a search", async () => {
		const paths: string[] = [];
		const api = {
			get: async (path: string) => {
				paths.push(path);
				return { data: { total: 0, branches: [] }, headers: new Headers() };
			},
		} as unknown as Api;
		const { signal } = new AbortController();
		await searchQuery(api, "hashbrown", "branches", pasted).queryFn();
		await rowQuery(api, "hashbrown", "branches", pasted, false).queryFn({
			signal,
		});
		paths.push(usersPath(pasted, 1, 8));
		const list = { ...DEFAULT_SEARCH, search: pasted };
		paths.push(`/?${apiParams(list, { offset: 0, perPage: 8 })}`);
		expect(
			paths.map((path) =>
				new URL(path, "https://bencher.example").searchParams.get("search"),
			),
		).toEqual([cut, cut, cut, cut]);
	});
});
