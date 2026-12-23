import type { APIRequestContext } from "@playwright/test";
import { isRedirectPage, sitemapPages } from "./docs";
import { expect, test } from "./fixtures";

// A link in an index, as a path on this server: a Bencher Cloud build's
// links name bencher.dev, and a self-hosted build's are root-relative.
const local = (link: string) => {
	const url = new URL(link, "http://x");
	return `${url.pathname}${url.search}`;
};

/** The section indexes, under `## Docs`. */
const docs = (index: string) =>
	index.split("## Docs")[1]?.split("## Discovery")[0] ?? "";

const links = (markdown: string) =>
	[...markdown.matchAll(/\]\(([^)\s]+)\)/g)].map(([, link]) => link ?? "");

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
	const sections = links(docs(body));
	expect(body.indexOf("What changed since your training:")).toBeLessThan(
		body.indexOf("## Docs"),
	);
	expect(body).not.toMatch(/\]\([^)]*<QUERY>/);
	// Each section by its name, in the tab row's order, then the learn posts.
	expect(
		[...docs(body).matchAll(/^- \[([^\]]+)\]/gm)].map(([, name]) => name),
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

/** The other languages, which each index names in 1 line. */
const languagesOf = (index: string) => {
	const [line = ""] = /^Every page is also in .*$/m.exec(index) ?? [];
	return [...line.matchAll(/`([a-z]{2})`/g)].map(([, lang]) => lang ?? "");
};

// Kills an English page that an agent cannot reach from an index, a list that
// stands for pages it does not link, a language line that is not true of each
// page, and a full file that drops a page.
test("every English twin is in an index or in a list it links, in each language it names, and in llms-full.txt", async ({
	request,
}) => {
	test.setTimeout(300_000);
	const body = await (await get(request, "/llms.txt")).text();
	const languages = languagesOf(body);
	expect(languages).toEqual(["de", "es", "fr", "ja", "ko", "pt", "ru", "zh"]);
	const listed = new Set<string>();
	for (const section of links(docs(body))) {
		const index = await (await get(request, local(section))).text();
		expect(languagesOf(index), section).toEqual(languages);
		for (const line of index.split("\n").filter((each) => /^- \[/.test(each))) {
			const [twin = ""] = links(line).map(local);
			listed.add(twin);
			const more = Number(
				/\((\d+) more pages, each at `[^`]+`\)$/.exec(line)?.[1] ?? 0,
			);
			if (more > 0) {
				const under = links(await (await get(request, twin)).text())
					.map(local)
					.filter((each) => each.startsWith(twin.replace(/\.md$/, "/")));
				expect(new Set(under).size, twin).toBe(more);
				for (const each of under) {
					listed.add(each);
				}
			}
		}
	}
	const full = await (await get(request, "/llms-full.txt")).text();
	expect(full.match(/\*\*For agents\.\*\*/g)?.length).toBe(1);

	const missing: string[] = [];
	for (const page of await sitemapPages(request)) {
		if (/^\/[a-z]{2}\//.test(page)) {
			continue;
		}
		const twin = `${page.replace(/\/$/, "")}.md`;
		if (
			!(listed.has(twin) || page === "/docs/") &&
			!isRedirectPage(await (await request.get(page)).text())
		) {
			missing.push(`${twin}: in no index`);
		}
	}
	const check = async (twin: string) => {
		const [, url] =
			/\nurl: "([^"]+)"\n/.exec(await (await get(request, twin)).text()) ?? [];
		if (!full.includes(`\nurl: "${url}"\n`)) {
			missing.push(`${twin}: not in llms-full.txt`);
		}
		for (const lang of languages) {
			const path = `/${lang}${twin}`;
			const { status, locale } = await request
				.get(path, { maxRedirects: 0 })
				.then(async (response) => ({
					status: response.status(),
					locale: /\nlocale: "([^"]+)"\n/.exec(await response.text())?.[1],
				}));
			if (status !== 200 || locale !== lang) {
				missing.push(`${path}: ${status} ${locale}`);
			}
		}
	};
	const twins = [...listed];
	for (let at = 0; at < twins.length; at += 16) {
		await Promise.all(twins.slice(at, at + 16).map(check));
	}
	expect(listed.size).toBeGreaterThan(400);
	expect(missing).toEqual([]);
});
