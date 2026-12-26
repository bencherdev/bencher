import { afterEach, describe, expect, test, vi } from "vitest";
import { Language } from "../../../i18n/ui";
import { mkdir, mkdtemp, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { indexFor, READ_MS, search } from "./endpoint";
import { SearchIndex } from "./search";
import { readIndex } from "./searchRuntime";
import { buildIndex } from "./terms.mjs";

const index = (sections: Record<string, string>) => async (lang: Language) =>
	new SearchIndex(
		buildIndex(
			[
				{
					u: `/${lang === Language.en ? "" : `${lang}/`}docs/concepts/thresholds/`,
					t: "Thresholds",
					s: "concepts",
					m: sections[lang] ?? "",
				},
			],
			lang,
		),
		lang,
	);
/** A locale's index file as the build writes it. */
const built = JSON.stringify(
	buildIndex([{ u: "/docs/a/", t: "A", s: "concepts", m: "alpha" }]),
);
/** The time that a slow read takes, in milliseconds. */
const SLOW_MS = 20;
const slowly = async (file: string) => {
	await new Promise((resolve) => setTimeout(resolve, SLOW_MS));
	return file;
};
const INDEX = index({ en: "threshold alerts", de: "Schwellenwert threshold" });
const at = (query: string, origin = "https://bencher.dev") =>
	new URL(`${origin}/.well-known/search${query}`);

afterEach(() => {
	vi.useRealTimers();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
});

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
			"- URL: https://bencher.dev/docs/concepts/thresholds/",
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
			"https://docs.example/de/docs/concepts/thresholds/",
		);
		expect(hits[0].path).toBe("/de/docs/concepts/thresholds/");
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
		expect(markdown.body).toContain("\n- URL: /docs/concepts/thresholds/\n");
		expect(markdown.body).not.toContain("bencher.dev");
		const json = await search(at("?q=threshold"), "application/json", INDEX);
		expect(JSON.parse(json.body).hits[0].url).toBe(
			"/docs/concepts/thresholds/",
		);
	});

	// Kills a locale with no index that answers as though nothing matched,
	// and a read that failed once and fails every later search.
	test("answers 503 where the index is missing or broken, until a read of it works", async () => {
		for (const file of [undefined, "{not json"]) {
			const held = new Map();
			const broken = (lang: Language) => indexFor(lang, async () => file, held);
			for (const accept of ["*/*", "application/json"]) {
				const answer = await search(at("?q=threshold"), accept, broken);
				expect(answer.status).toBe(503);
				expect(answer.body).toContain("Search in en is unavailable");
				expect(answer.headers["Cache-Control"]).toBe("no-store");
			}
			const answer = await search(at("?q=alpha"), "*/*", (lang) =>
				indexFor(lang, async () => built, held),
			);
			expect(answer.status).toBe(200);
		}
	});

	// Kills searches that wait forever for a read that never ends, as a Worker's
	// can when its own request ends, and searches that then each read the file.
	test("answers, from one more read, while an earlier search's read never ends", async () => {
		vi.useFakeTimers();
		const held = new Map();
		let reads = 0;
		const read = () => {
			reads += 1;
			return reads === 1 ? new Promise<string>(() => {}) : slowly(built);
		};
		void indexFor(Language.en, read, held);
		const answers = Promise.all(
			Array.from({ length: 100 }, () =>
				search(at("?q=alpha"), "*/*", (lang) => indexFor(lang, read, held)),
			),
		);
		await vi.advanceTimersByTimeAsync(READ_MS + SLOW_MS);
		for (const { status } of await answers) {
			expect(status).toBe(200);
		}
		expect(reads).toBe(2);
	});

	// Kills a read that ended with its own request and fails every later search:
	// on a Worker, only the searches that share such a read see it fail.
	test("answers after a read that only the searches sharing it see fail", async () => {
		const held = new Map([
			[
				Language.en,
				{
					index: Promise.reject(new Error("its request has ended")),
					started: Date.now(),
				},
			],
		]);
		const later = () =>
			search(at("?q=alpha"), "*/*", (lang) =>
				indexFor(lang, async () => built, held),
			);
		expect((await later()).status).toBe(503);
		expect((await later()).status).toBe(200);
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

	// Kills a locale whose index is parsed again on every search, or once the
	// time that searches share a read for is over, as a reader cycling through
	// locales would make it on either runtime.
	test("is read once per locale, however the searches cycle", async () => {
		vi.useFakeTimers();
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
			vi.advanceTimersByTime(READ_MS);
		}
		expect(new Set(reads).size).toBe(9);
	});

	// Kills searches that arrive together and each read the whole file, which
	// holds as many copies of it in memory.
	test("is read once for all the searches that arrive before it is parsed", async () => {
		const held = new Map();
		let reads = 0;
		const read = () => {
			reads += 1;
			return slowly(built);
		};
		const found = await Promise.all(
			Array.from({ length: 100 }, () => indexFor(Language.en, read, held)),
		);
		expect(reads).toBe(1);
		expect(new Set(found).size).toBe(1);
	});

	// Kills an index that only the search that started its read holds for good:
	// on a Worker, that search can be gone when the read ends.
	test("is held by a search that only shares its read", async () => {
		vi.useFakeTimers();
		const shared = new SearchIndex(JSON.parse(built), Language.en);
		const held = new Map([
			[Language.en, { index: Promise.resolve(shared), started: Date.now() }],
		]);
		const read = vi.fn(async () => built);
		expect(await indexFor(Language.en, read, held)).toBe(shared);
		vi.advanceTimersByTime(READ_MS);
		expect(await indexFor(Language.en, read, held)).toBe(shared);
		expect(read).not.toHaveBeenCalled();
	});

	// Kills a slow read that fails and drops the index that a later read gave.
	test("stays when an earlier read of it fails", async () => {
		vi.useFakeTimers();
		const held = new Map();
		const slow = Promise.withResolvers<string>();
		const read = vi
			.fn(async () => built)
			.mockImplementationOnce(() => slow.promise);
		const first = indexFor(Language.en, read, held);
		vi.advanceTimersByTime(READ_MS);
		const found = await indexFor(Language.en, read, held);
		slow.reject(new Error("too late"));
		await expect(first).rejects.toThrow("too late");
		expect(await indexFor(Language.en, read, held)).toBe(found);
		expect(read).toHaveBeenCalledTimes(2);
	});

	// Kills a broken index that writes a line to the log for each search that
	// shares its read.
	test("is logged once for all the searches that share a read that fails", async () => {
		const logged = vi.spyOn(console, "error").mockImplementation(() => {});
		const held = new Map();
		const searches = await Promise.allSettled(
			Array.from({ length: 100 }, () =>
				indexFor(Language.en, async () => "{not json", held),
			),
		);
		expect(new Set(searches.map(({ status }) => status))).toEqual(
			new Set(["rejected"]),
		);
		expect(logged).toHaveBeenCalledOnce();
	});
});

describe("the Worker's read of the index", () => {
	// Kills a read that ends with the request that started it, which fails for
	// every other search that shares it.
	test("goes on when its request ends", async () => {
		const waitUntil = vi.fn();
		vi.doMock("cloudflare:workers", () => ({
			env: { ASSETS: { fetch: async () => new Response(built) } },
			waitUntil,
		}));
		vi.stubGlobal("__BENCHER_SEARCH__", { dir: "_search" });
		const { readIndex } = await import("./searchRuntime.cloudflare");
		const read = readIndex("en");
		expect(waitUntil).toHaveBeenCalledExactlyOnceWith(read);
		expect(await read).toBe(built);
	});
});
