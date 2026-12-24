import { expect, test } from "vitest";
import { parseProfileView, profileViewSearch } from "./view";

const parse = (search: string) => parseProfileView(new URLSearchParams(search));

// Kills a field dropped on the way out or misread on the way in, and one written
// into the link of the whole profile.
test.each([
	["", {}],
	["profile=p1", { file: "p1" }],
	["frame=1x3k9qz0ab", { frame: "1x3k9qz0ab" }],
	["compare=share", { share: true }],
	["profile=p1&frame=z&compare=share", { file: "p1", frame: "z", share: true }],
])("round trips %s", (search, view) => {
	expect(profileViewSearch(view)).toBe(search);
	expect(profileViewSearch(parse(search))).toBe(search);
	expect(parse(search)).toMatchObject(view);
});

test("reads a view it does not know as time", () => {
	expect(parse("compare=samples&profile=").share).toBe(false);
	expect(profileViewSearch(parse("compare=samples&profile="))).toBe("");
});
