import type { APIRequestContext } from "@playwright/test";
import { links, local, sectionIndexes } from "./docs";
import { expect, test } from "./fixtures";

const get = async (request: APIRequestContext, path: string) => {
	const response = await request.get(path);
	expect(response.status(), path).toBe(200);
	return response;
};

// Kills an index out of the plan's order, a section with no index of its
// own, and a link in any index that leads nowhere or to an old path.
test("llms.txt lists each section's index, what changed, and discovery, and every link resolves", async ({
	request,
}) => {
	test.setTimeout(300_000);
	const index = await get(request, "/llms.txt");
	expect(index.headers()["content-type"]).toMatch(/^text\/plain/);
	const body = await index.text();
	expect(body.split("\n").filter((line) => line.startsWith("#"))).toEqual([
		"# Bencher",
		"## Docs",
		"## Discovery",
	]);
	const sections = links(sectionIndexes(body));
	expect(body.indexOf("What changed since your training:")).toBeLessThan(
		body.indexOf("## Docs"),
	);
	expect(body).not.toMatch(/\]\([^)]*<QUERY>/);
	// Each section by its name, in the tab row's order, then the learn posts.
	expect(
		[...sectionIndexes(body).matchAll(/^- \[([^\]]+)\]/gm)].map(
			([, name]) => name,
		),
	).toEqual([
		"Get started",
		"Guides",
		"Concepts",
		"Harnesses",
		"Reference",
		"API",
		"Agents",
		"Learn",
	]);
	expect(body).toContain("`BENCHER_API_KEY` replaces `BENCHER_API_TOKEN`.");
	expect(body).toContain("/v1/bmf.json)");
	expect(body).toContain("/llms-full.txt)");

	const broken: string[] = [];
	const seen = new Set<string>();
	const check = async (link: string) => {
		const path = local(link);
		if (seen.has(path)) {
			return;
		}
		seen.add(path);
		const response = await request.get(path, { maxRedirects: 0 });
		if (response.status() !== 200) {
			broken.push(`${path}: ${response.status()}`);
		}
	};
	for (const link of links(body)) {
		await check(link);
	}
	for (const section of sections) {
		const text = await (await get(request, local(section))).text();
		// Every link is under a heading, where the format's parsers look for it.
		expect(text, section).toMatch(
			/^# [^\n]+\n\nEvery page is also in 8 more languages, [^\n]+\n\n## /,
		);
		// An agent reads a section's index whole: some 10,000 tokens at most.
		expect(text.length, section).toBeLessThan(40_000);
		await Promise.all(links(text).map(check));
	}
	expect(broken).toEqual([]);
});
