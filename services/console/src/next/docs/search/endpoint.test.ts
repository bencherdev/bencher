import { describe, expect, test } from "vitest";
import { Language } from "../../../i18n/ui";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { indexFor, search } from "./endpoint";
import { SearchIndex } from "./search";
import { readIndex } from "./searchRuntime";
import { buildIndex } from "./terms.mjs";

const index = (sections: Record<string, string>) => async (lang: Language) =>
	new SearchIndex(
		buildIndex(
			[
				{
					u: `/${lang === Language.en ? "" : `${lang}/`}docs/explanation/thresholds/`,
					t: "Thresholds",
					s: "explanation",
					m: sections[lang] ?? "",
				},
			],
			lang,
		),
		lang,
	);
/** A locale's index file as the build writes it. */
const built = JSON.stringify(
	buildIndex([{ u: "/docs/a/", t: "A", s: "explanation", m: "alpha" }]),
);
const INDEX = index({ en: "threshold alerts", de: "Schwellenwert threshold" });
const at = (query: string, origin = "https://bencher.dev") =>
	new URL(`${origin}/.well-known/search${query}`);

describe("the search endpoint", () => {
	// Kills an endpoint that answers an empty query with every section, or with an error page.
	test("asks for a query it was not given", async () => {
		const answer = await search(at(""), null, INDEX);
		expect(answer.status).toBe(400);
		expect(answer.headers["Content-Type"]).toBe("text/markdown; charset=utf-8");
		expect(answer.body).toContain("?q=");
	});

	// Kills an agent's search answered with anything but Markdown, or a
	// Worker's answered with relative URLs.
	test("answers in Markdown with absolute URLs on the Worker, in English by default", async () => {
		const url = at("?q=threshold");
		const answer = await search(url, "*/*", INDEX, url.origin);
		expect(answer.status).toBe(200);
		expect(answer.headers["Content-Type"]).toBe("text/markdown; charset=utf-8");
		expect(answer.headers.Vary).toBe("Accept");
		expect(answer.body).toContain(
			"- URL: https://bencher.dev/docs/explanation/thresholds/",
		);
	});

	// Kills a reader in another locale searched in English, a search box that
	// cannot read the answer, and a hit at an address the reader did not use.
	test("searches the asked locale, and answers JSON to a client that accepts it", async () => {
		const url = at("?q=schwellenwert&lang=de", "https://docs.example");
		const answer = await search(url, "application/json", INDEX, url.origin);
		expect(answer.headers["Content-Type"]).toBe(
			"application/json; charset=utf-8",
		);
		const { lang, hits } = JSON.parse(answer.body);
		expect(lang).toBe("de");
		expect(hits[0].url).toBe(
			"https://docs.example/de/docs/explanation/thresholds/",
		);
		expect(hits[0].path).toBe("/de/docs/explanation/thresholds/");
		const unknown = JSON.parse(
			(await search(at("?q=threshold&lang=xx"), "application/json", INDEX))
				.body,
		);
		expect(unknown.lang).toBe("en");
	});

	// Kills a self-hosted answer whose URLs name a host from the request,
	// which a reader can forge.
	test("answers root-relative URLs on Node", async () => {
		const markdown = await search(at("?q=threshold"), "*/*", INDEX);
		expect(markdown.body).toContain("\n- URL: /docs/explanation/thresholds/\n");
		expect(markdown.body).not.toContain("bencher.dev");
		const json = await search(at("?q=threshold"), "application/json", INDEX);
		expect(JSON.parse(json.body).hits[0].url).toBe(
			"/docs/explanation/thresholds/",
		);
	});

	// Kills a locale with no index that answers as though nothing matched,
	// and a broken index parsed again on every search.
	test("answers 503 where the index is missing or broken, reading it once", async () => {
		for (const file of [undefined, "{not json"]) {
			const held = new Map();
			let reads = 0;
			const read = async () => {
				reads += 1;
				return file;
			};
			const broken = (lang: Language) => indexFor(lang, read, held);
			for (const accept of ["*/*", "application/json"]) {
				const answer = await search(at("?q=threshold"), accept, broken);
				expect(answer.status).toBe(503);
				expect(answer.body).toContain("Search in en is unavailable");
				expect(answer.headers["Cache-Control"]).toBe("no-store");
			}
			expect(reads).toBe(1);
		}
	});

	// Kills a query the endpoint reads past its cap, which a long request
	// could block the server with.
	test("reads no more of a query than its cap", async () => {
		const answer = await search(
			at(`?q=${"threshold ".repeat(1_000)}`),
			"application/json",
			INDEX,
		);
		expect(JSON.parse(answer.body).query.length).toBeLessThanOrEqual(256);
	});
});

describe("the index", () => {
	// Kills a server that cannot find the index the build wrote beside its
	// pages, from a module at any depth of its build, and one that breaks
	// where no build wrote one.
	test("is read from the client build beside the server's", async () => {
		const root = await mkdtemp(join(tmpdir(), "search-"));
		await mkdir(join(root, "dist/server/chunks/deep"), { recursive: true });
		await mkdir(join(root, "dist/client/_search"), { recursive: true });
		await writeFile(join(root, "dist/client/_search/en.json"), built);
		const layout = { server: "server", client: "../client", dir: "_search" };
		for (const from of [
			"dist/server/entry.mjs",
			"dist/server/chunks/deep/endpoint.mjs",
		]) {
			expect(await readIndex("en", join(root, from), layout)).toBe(built);
		}
		expect(
			await readIndex("de", join(root, "dist/server/entry.mjs"), layout),
		).toBeUndefined();
		expect(
			await readIndex("en", join(root, "src/endpoint.ts"), layout),
		).toBeUndefined();
	});

	// Kills a locale whose index is parsed again on every search, as a
	// reader cycling through locales would make it on either runtime.
	test("is read once per locale, however the searches cycle", async () => {
		const reads: Language[] = [];
		const read = async (lang: Language) => {
			reads.push(lang);
			return built;
		};
		const held = new Map();
		const first = await indexFor(Language.ko, read, held);
		expect(await indexFor(Language.ko, read, held)).toBe(first);
		expect(first.search("alpha")).toHaveLength(1);
		for (const round of [1, 2, 3]) {
			for (const lang of Object.values(Language)) {
				await indexFor(lang, read, held);
			}
			expect(reads, `round ${round}`).toHaveLength(9);
		}
		expect(new Set(reads).size).toBe(9);
	});
});
