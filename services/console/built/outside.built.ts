import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { unchecked } from "../e2e/outside";
import { htmlPages } from "./site";

// Kills a page that runs a script or takes a stylesheet of another origin whatever it holds.
test("every script and stylesheet of another origin has its hash", () => {
	const pages = htmlPages();
	expect(pages.length).toBeGreaterThan(800);
	const found = new Map<string, string>();
	for (const { file, path } of pages) {
		for (const tag of unchecked(readFileSync(file, "utf8"))) {
			found.set(tag, path);
		}
	}
	expect([...found]).toEqual([]);
});
