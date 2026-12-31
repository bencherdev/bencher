import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { createTestHarness, type TestHarness } from "wrangler";
import repository from "../src/next/directory/document.json" with {
	type: "json",
};
import { read } from "./site";

const EXPLORE = "https://bencher.dev/explore/";
const SERVER = fileURLToPath(new URL("../dist/server/", import.meta.url));

/** What the build deploys, for production or for the dev site. */
const built = JSON.parse(readFileSync(`${SERVER}wrangler.json`, "utf8"));

const repositories = (html: string) =>
	[
		...html.matchAll(/<h2 class="dir-name">\s*<a [^>]*aria-label="([^"]+)"/g),
	].map(([, name]) => name);
const slugs = (html: string) =>
	[...html.matchAll(/href="\/perf\/([^?"]+)\?/g)].map(([, slug]) => slug);

/** The built Worker, with or without the namespace that production has. */
const serve = (bindings: { binding: string }[]) => {
	let server: TestHarness;
	beforeAll(async () => {
		server = createTestHarness({
			root: SERVER,
			workers: [{ config: { ...built, kv_namespaces: bindings } }],
		});
		await server.listen();
	});
	afterAll(() => server.close());
	return {
		get: async (path: string) => {
			const response = await server.fetch(path);
			return { response, html: await response.text() };
		},
		put: async (text: string) => {
			const { EXPLORE } = await server
				.getWorker<{
					EXPLORE: { put: (key: string, text: string) => Promise<void> };
				}>()
				.getEnv();
			await EXPLORE.put("document", text);
		},
	};
};

const byStars = (projects: { slug: string; stars: number }[]) =>
	projects.toSorted((a, b) => b.stars - a.stars).map(({ slug }) => slug);

describe("Explore on production's Worker", () => {
	const { get, put } = serve([{ binding: "EXPLORE" }]);

	// Kills a page that stays as the build drew it, or that counts on the
	// repository's projects and their order.
	test("draws the document in Workers KV, and the repository's until there is one", async () => {
		const first = await get("/explore/");
		expect(slugs(first.html)).toEqual(byStars(repository.projects));

		const [git, servo, pnpm] = repository.projects;
		await put(
			JSON.stringify({
				projects: [git, { ...pnpm, stars: 9_000_000 }, { ...servo, runs: 7 }],
			}),
		);
		const next = await get("/explore/");
		expect(repositories(next.html)).toEqual([
			"pnpm/pnpm",
			"git/git",
			"servo/servo",
		]);
		expect(next.html).toMatch(/All <small>3<\/small>/);
		expect(next.html).toContain("<b>7</b> runs");

		await put('{"projects":[');
		expect(slugs((await get("/explore/")).html)).toEqual(
			byStars(repository.projects),
		);
	});

	// Kills a page that a browser keeps for longer than a refresh, one that search
	// engines or link previews find at 2 addresses, and one that loads a file the build did not write.
	test("may be kept for 5 minutes, and has 1 address", async () => {
		for (const path of ["/explore", "/explore/", "/explore/?utm_source=a"]) {
			const { response, html } = await get(path);
			expect(response.status).toBe(200);
			expect(response.headers.get("cache-control")).toBe("public, max-age=300");
			expect(html).toContain(`<link rel="canonical" href="${EXPLORE}"`);
			expect(html).toContain(`<meta property="og:url" content="${EXPLORE}"`);
			const files = [...html.matchAll(/(?:src|href)="(\/assets\/[^"]+)"/g)].map(
				([, file]) => file ?? "",
			);
			expect(files.length).toBeGreaterThan(repository.projects.length);
			expect(files.filter((file) => read(file) === undefined)).toEqual([]);
			expect(html).not.toContain("@@BENCHER");
		}
	});
});

describe("Explore on the dev site's Worker", () => {
	const { get } = serve([]);

	// Kills an error where there is no Workers KV.
	test("draws the repository's document", async () => {
		const { response, html } = await get("/explore/");
		expect(response.status).toBe(200);
		expect(slugs(html)).toEqual(byStars(repository.projects));
	});
});

// Kills a production page that never leaves the repository's document, a binding
// with no ID, whose namespace depends on the deploy before, and a dev site with a
// namespace, which nothing fills.
test("production alone has the namespace", () => {
	expect(built.kv_namespaces).toEqual(
		built.name === "console"
			? [{ binding: "EXPLORE", id: expect.stringMatching(/^[0-9a-f]{32}$/) }]
			: [],
	);
});

// Kills an Explore page that search engines do not find.
test("Explore is in the sitemap", () => {
	const locs = (path: string) =>
		[...(read(path) ?? "").matchAll(/<loc>([^<]+)<\/loc>/g)].map(
			([, loc]) => loc ?? "",
		);
	expect(
		locs("/sitemap-index.xml")
			.flatMap((sitemap) => locs(new URL(sitemap).pathname))
			.filter((loc) => loc.includes("/explore")),
	).toEqual([EXPLORE]);
});
