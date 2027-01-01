import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { gunzipSync } from "node:zlib";
import { describe, expect, test } from "vitest";
import { apiCatalog } from "../catalog";
import {
	CONTENT_SIGNAL,
	MCP_CARD_SCHEMA,
	SKILLS_SCHEMA,
	aiCatalog,
	changelogFeed,
	headersFile,
	mcpCard,
	skillArchive,
	skillFrontmatter,
	skillsIndex,
	withHeaders,
} from "./discovery.mjs";
import { canonicalLink, twinFiles } from "./paths.mjs";

const SITE = "https://bencher.dev";

/** Each file in a gzipped tar, by its name, as a client unpacks it. */
const untar = (archive: Buffer) => {
	const tar = gunzipSync(archive);
	const files = new Map<string, string>();
	for (let at = 0; at + 512 <= tar.length; ) {
		const name = tar
			.subarray(at, at + 100)
			.toString()
			.replace(/\0.*$/s, "");
		if (!name) {
			break;
		}
		const size = Number.parseInt(
			tar
				.subarray(at + 124, at + 136)
				.toString()
				.replace(/\0.*$/s, ""),
			8,
		);
		files.set(name, tar.subarray(at + 512, at + 512 + size).toString());
		at += 512 + Math.ceil(size / 512) * 512;
	}
	return files;
};

describe("skills", () => {
	// Kills a skill read with a cut description, or a name from anywhere but its frontmatter.
	test("reads a skill's name and folded description from its frontmatter", () => {
		expect(
			skillFrontmatter(
				"---\nname: bencher\ndescription: >\n  Guide for using Bencher.\n  Use when the user benchmarks.\nlicense: MIT\n---\n# Bencher\n",
			),
		).toEqual({
			name: "bencher",
			description: "Guide for using Bencher. Use when the user benchmarks.",
		});
		expect(
			skillFrontmatter('---\nname: x\ndescription: "One line"\n---\n'),
		).toEqual({ name: "x", description: "One line" });
	});

	// Kills an archive a client cannot unpack, one that nests the skill in a
	// folder, loses a supporting file, or changes between builds of the same files.
	test("packs a skill's files at the archive's root, the same each time", () => {
		const files = [
			{ name: "ci.md", data: Buffer.from("# CI\n") },
			{
				name: "SKILL.md",
				data: Buffer.from("---\nname: x\n---\nSee [ci](./ci.md)\n"),
			},
		];
		const archive = skillArchive(files);
		expect(archive.equals(skillArchive([...files].reverse()))).toBe(true);
		// Pinned, so a machine or a zlib that writes other bytes fails here.
		expect(createHash("sha256").update(archive).digest("hex")).toBe(
			"daa803afa42906b789c91a93772e077c51339436c57659a8971f96f4b1315304",
		);
		expect([...untar(archive)]).toEqual([
			["SKILL.md", "---\nname: x\n---\nSee [ci](./ci.md)\n"],
			["ci.md", "# CI\n"],
		]);
	});

	// Kills an index another client cannot read: no schema, or an entry
	// without its name, type, description, URL, or digest.
	test("lists each skill as an archive, with its name, description, URL, and digest", () => {
		expect(
			skillsIndex([
				{
					name: "bencher",
					description: "Guide",
					url: "/.well-known/agent-skills/bencher.tar.gz",
					archive: Buffer.from("abc"),
				},
			]),
		).toEqual({
			$schema: SKILLS_SCHEMA,
			skills: [
				{
					name: "bencher",
					type: "archive",
					description: "Guide",
					url: "/.well-known/agent-skills/bencher.tar.gz",
					digest:
						"sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
				},
			],
		});
	});
});

describe("apiCatalog", () => {
	// Kills a catalog that is not an RFC 9727 linkset, or that names no OpenAPI description.
	test("links the API to its OpenAPI description and its docs", () => {
		expect(
			apiCatalog({
				origin: SITE,
				api: "https://api.bencher.dev",
			}),
		).toEqual({
			linkset: [
				{
					anchor: `${SITE}/.well-known/api-catalog`,
					item: [{ href: "https://api.bencher.dev" }],
				},
				{
					anchor: "https://api.bencher.dev",
					"service-desc": [
						{
							href: `${SITE}/download/openapi.json`,
							type: "application/vnd.oai.openapi+json",
						},
					],
					"service-doc": [{ href: `${SITE}/docs/api/`, type: "text/html" }],
				},
			],
		});
	});
});

describe("mcpCard", () => {
	// Kills a card that points anywhere but Bencher Cloud's MCP server, or
	// that lacks a member the server card schema requires.
	test("points to mcp.bencher.dev over streamable HTTP", () => {
		const card = mcpCard({ version: "0.6.20", site: SITE });
		expect(card.$schema).toBe(MCP_CARD_SCHEMA);
		expect(MCP_CARD_SCHEMA).toBe(
			"https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json",
		);
		expect(card.name).toBe("dev.bencher/bencher");
		// The schema's own limits.
		expect(card.name).toMatch(/^[a-zA-Z0-9.-]+\/[a-zA-Z0-9._-]+$/);
		expect(card.description.length).toBeGreaterThan(0);
		expect(card.description.length).toBeLessThanOrEqual(100);
		expect(card.remotes).toEqual([
			{ type: "streamable-http", url: "https://mcp.bencher.dev/mcp" },
		]);
		expect(card.version).toBe("0.6.20");
		expect(card.websiteUrl).toBe(`${SITE}/docs/`);
		expect(
			mcpCard({ version: "0.6.20", site: SITE, env: "dev" }).remotes[0]?.url,
		).toBe("https://dev.mcp.bencher.dev/mcp");
	});
});

describe("aiCatalog", () => {
	// Kills a catalog that a client cannot read, or that does not hold the card inline.
	test("holds the server card inline, as an AI Catalog entry", () => {
		const card = mcpCard({ version: "0.6.20", site: SITE });
		expect(aiCatalog({ card, site: SITE })).toEqual({
			specVersion: "0.9",
			entries: [
				{
					identifier: "urn:air:bencher.dev:bencher:mcp",
					type: "application/mcp-server-card+json",
					data: card,
				},
			],
		});
	});
});

describe("changelogFeed", () => {
	const feed = changelogFeed({
		sections: [
			{ u: "/docs/reference/changelog/", m: "# Bencher Changelog" },
			{
				u: "/docs/reference/changelog/#pending-v0621",
				h: "Pending v0.6.21",
				m: "## Pending `v0.6.21`\n\n- Not out",
			},
			{
				u: "/docs/reference/changelog/#v0620",
				h: "v0.6.20 (2026-12-16)",
				m: "## `v0.6.20` (2026-12-16)\n\n- Fix `a < b` in [the docs](/docs/x/)\n- Add **it**\n  - Under it",
			},
			{
				u: "/docs/reference/changelog/#0612",
				h: "0.6.12",
				m: "## `0.6.12`\n\n- Old",
			},
		],
		site: SITE,
		feed: `${SITE}/changelog.atom`,
		updated: "2026-12-18T06:00:00Z",
	});

	// Kills a feed with an unreleased version, a lost release, or text that
	// breaks the XML.
	test("holds each release, newest first, as Atom", () => {
		expect(
			feed.startsWith(
				'<?xml version="1.0" encoding="utf-8"?>\n<feed xmlns="http://www.w3.org/2005/Atom">',
			),
		).toBe(true);
		expect(feed).not.toContain("Not out");
		expect(feed.match(/<entry>/g)?.length).toBe(2);
		expect(feed.indexOf("<title>v0.6.20</title>")).toBeLessThan(
			feed.indexOf("<title>0.6.12</title>"),
		);
		expect(feed).toContain(
			`<link href="${SITE}/docs/reference/changelog/#v0620"/>`,
		);
		expect(feed).toContain(`<id>${SITE}/docs/reference/changelog/#v0620</id>`);
		// Each release is dated by its heading, and one with no date by the page.
		expect(feed).toMatch(
			/<title>v0\.6\.20<\/title>[\s\S]*?<updated>2026-12-16T00:00:00Z<\/updated>/,
		);
		expect(feed).toMatch(
			/<title>0\.6\.12<\/title>[\s\S]*?<updated>2026-12-18T06:00:00Z<\/updated>/,
		);
		expect(feed).toContain(`<link rel="self" href="${SITE}/changelog.atom"/>`);
		expect(feed.split("<entry>")[0]).toContain(
			"<updated>2026-12-18T06:00:00Z</updated>",
		);
		expect(feed).toContain(
			"&lt;li&gt;Fix &lt;code&gt;a &amp;lt; b&lt;/code&gt; in &lt;a href=&quot;https://bencher.dev/docs/x/&quot;&gt;the docs&lt;/a&gt;&lt;/li&gt;",
		);
		expect(feed).toContain("&lt;strong&gt;it&lt;/strong&gt;");
		expect(feed).toContain("&lt;li&gt;Under it&lt;/li&gt;");
	});

	// Kills a feed older than its newest release, which a reader that checks
	// the feed's own date would skip.
	test("is as new as its newest release, or as the page where that is newer", () => {
		const dateOf = (updated: string) => {
			const [head = ""] = changelogFeed({
				sections: [
					{
						u: "/docs/reference/changelog/#v0622",
						h: "v0.6.22 (2026-12-28)",
						m: "## `v0.6.22` (2026-12-28)\n\n- New",
					},
				],
				site: SITE,
				feed: `${SITE}/changelog.atom`,
				updated,
			}).split("<entry>");
			return /<updated>([^<]+)<\/updated>/.exec(head)?.[1];
		};
		expect(dateOf("2026-12-22T02:12:00Z")).toBe("2026-12-28T00:00:00Z");
		expect(dateOf("2026-12-29T02:12:00Z")).toBe("2026-12-29T02:12:00Z");
	});
});

describe("the changelog", () => {
	// Kills a release with no date, which its feed entry could not carry.
	test("dates every release heading", () => {
		const changelog = readFileSync(
			new URL(
				"../../../chunks/docs-reference/changelog/en/changelog.mdx",
				import.meta.url,
			),
			"utf8",
		);
		const undated = changelog
			.split("\n")
			.filter(
				(line) =>
					line.startsWith("## ") &&
					!line.startsWith("## Pending") &&
					!/^## `v?\d+\.\d+\.\d+` \(\d{4}-\d{2}-\d{2}\)$/.test(line),
			);
		expect(undated).toEqual([]);
	});
});

describe("content signals", () => {
	// Kills a robots.txt that drops a path's signal, signals the whole site or
	// the Console, or opens the Console or perf pages.
	test("robots.txt scopes the signal to the docs, learn, and llms.txt paths", () => {
		const robots = readFileSync(
			new URL("../../../../public/robots.txt", import.meta.url),
			"utf8",
		).split("\n");
		expect(CONTENT_SIGNAL).toBe("ai-train=yes, search=yes, ai-input=yes");
		expect(robots.filter((line) => /content-signal/i.test(line))).toEqual(
			[
				...["", "/de", "/es", "/fr", "/ja", "/ko", "/pt", "/ru", "/zh"].flatMap(
					(locale) => [`${locale}/docs/`, `${locale}/learn/`],
				),
				"/llms.txt",
				"/llms-full.txt",
			].map((path) => `Content-Signal: ${path} ${CONTENT_SIGNAL}`),
		);
		for (const rule of [
			"Disallow: /console$",
			"Disallow: /console/",
			"Disallow: /perf/*/*",
		]) {
			expect(robots).toContain(rule);
		}
	});

	// Kills a header sent on the Console, the perf pages, or sign-in, or
	// missing on a docs, API reference, or learn path in any locale.
	test("the header covers the docs, the API reference, and learn, in each locale", () => {
		const headers = headersFile(SITE);
		const rules = headers.trim().split("\n\n");
		const signals = rules.filter((rule) => rule.includes("Content-Signal"));
		expect(signals).toEqual(
			[
				"/docs/*",
				"/learn/*",
				"/:lang/docs/*",
				"/:lang/learn/*",
				"/llms.txt",
				"/llms-full.txt",
			].map((path) => `${path}\n  Content-Signal: ${CONTENT_SIGNAL}`),
		);
		expect(rules).toContain(
			"/.well-known/ai-catalog.json\n  Content-Type: application/ai-catalog+json",
		);
		// The MCP server speaks of the setup only once it reads the steps as Markdown.
		expect(rules).toContain(
			"/.well-known/agent-skills/*.md\n  ! Link\n  Content-Type: text/markdown; charset=utf-8",
		);
		expect(headers).not.toMatch(/console|perf|auth/);
	});

	// Kills a build that drops the adapter's rule for the hashed assets.
	test("adds to the rules _headers already holds", () => {
		const assets =
			"/assets/*\n  Cache-Control: public, max-age=31536000, immutable\n";
		expect(withHeaders(assets, SITE)).toBe(`${assets}\n${headersFile(SITE)}`);
		expect(withHeaders("", SITE)).toBe(headersFile(SITE));
	});
});

/**
 * The `Link` that Cloudflare sends for a path: the rules in the byte order of
 * their patterns, each `!` before its rule's own header, and a header set
 * twice joined with a comma.
 * https://developers.cloudflare.com/workers/static-assets/headers/
 */
const linkOf = (path: string) => {
	const links: string[] = [];
	const rules = headersFile(SITE)
		.trim()
		.split("\n\n")
		.map((rule) => rule.split("\n"))
		.sort(([a = ""], [b = ""]) => (a < b ? -1 : 1));
	for (const [pattern = "", ...lines] of rules) {
		const [before = "", after] = pattern.split("*");
		const matches =
			after === undefined
				? path === pattern
				: path.startsWith(before) &&
					path.endsWith(after) &&
					path.length >= before.length + after.length;
		if (!matches) {
			continue;
		}
		if (lines.includes("  ! Link")) {
			links.length = 0;
		}
		const splat = path.slice(before.length, path.length - (after?.length ?? 0));
		links.push(
			...lines
				.filter((line) => line.startsWith("  Link: "))
				.map((line) =>
					line.slice("  Link: ".length).replace(":splat", () => splat),
				),
		);
	}
	return links.join(", ") || undefined;
};

describe("a twin's canonical link", () => {
	const twins: [string, string][] = [
		"/docs/",
		"/learn/",
		"/docs/concepts/thresholds/",
		"/de/docs/concepts/thresholds/",
		"/ja/docs/",
		"/docs/harnesses/rust/criterion/",
		"/pt/learn/benchmarking/rust/criterion/",
	].map((page) => [page, `<${SITE}${page}>; rel="canonical"`]);

	// Kills a twin that a search engine ranks beside its page: one with no
	// link, one whose `index.md` names a page that does not exist, and a Node
	// server that answers with another link than Cloudflare does.
	test.each(twins)(
		"of %s names its page, at both of its paths",
		(page, link) => {
			for (const file of twinFiles(page)) {
				expect(linkOf(`/${file}`), file).toBe(link);
				expect(canonicalLink(`/${file}`, SITE), file).toBe(link);
			}
		},
	);

	// Kills a link sent on a page's HTML, or on an index or a skill's file, which have no page.
	test("is on the twins alone", () => {
		const others = [
			"/docs/",
			"/docs/llms.txt",
			"/llms-full.txt",
			"/.well-known/agent-skills/bencher/setup.md",
		];
		for (const path of [...others, "/.md"]) {
			expect(canonicalLink(path, SITE), path).toBeUndefined();
		}
		for (const path of others) {
			expect(linkOf(path), path).toBeUndefined();
		}
	});
});
