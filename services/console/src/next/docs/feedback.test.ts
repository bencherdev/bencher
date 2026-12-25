import { existsSync, readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { FEEDBACK } from "./build/block.mjs";
import { reportHref } from "./feedback";

const TEMPLATES = new URL(
	"../../../../../.github/ISSUE_TEMPLATE/",
	import.meta.url,
);

/** The ids of the form that a link names, which GitHub fills in from the link's query. */
const fieldsOf = (link: URL) => {
	const form = new URL(link.searchParams.get("template") ?? "", TEMPLATES);
	return existsSync(form)
		? [...readFileSync(form, "utf8").matchAll(/^ {4}id: (\w+)$/gm)].map(
				([, id]) => id,
			)
		: [];
};

const filled = (link: URL) =>
	[...link.searchParams.keys()].filter((key) => key !== "template");

describe("the docs feedback form", () => {
	// Kills a link whose form is gone or renamed, and a field that GitHub drops
	// with no error, since the form has no field of that name.
	test("has each field that the agent block fills in", () => {
		const [, href = ""] = /`(https:[^`]+)`/.exec(FEEDBACK) ?? [];
		const link = new URL(href);
		expect(link.pathname).toBe("/bencherdev/bencher/issues/new");
		expect(filled(link)).toEqual([
			"page",
			"quote",
			"problem",
			"workaround",
			"effect",
		]);
		expect(fieldsOf(link)).toEqual(filled(link));
	});

	// Kills a link that names no page or another one, and a field that the form lacks.
	test("opens from a page with the page filled in", () => {
		const link = new URL(reportHref("/ja/docs/agents/feedback/"));
		expect(link.searchParams.get("page")).toBe(
			"https://bencher.dev/ja/docs/agents/feedback/",
		);
		expect(fieldsOf(link)).toEqual(expect.arrayContaining(filled(link)));
	});

	// Kills a first form that takes the blank issue away from every other link.
	test("leaves the blank issue open to everyone", () => {
		expect(readFileSync(new URL("config.yml", TEMPLATES), "utf8")).toContain(
			"blank_issues_enabled: true",
		);
	});
});
