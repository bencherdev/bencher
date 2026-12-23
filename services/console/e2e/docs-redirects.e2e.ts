import { readFileSync } from "node:fs";
import type { APIRequestContext } from "@playwright/test";
import MOVES from "../src/next/docs/moves.json" with { type: "json" };
import { expect, test } from "./fixtures";

/**
 * Every path the site served before the docs moved: the sitemap, in all nine
 * locales, and the old paths that already redirected. Captured from a build
 * before the move, and never regenerated from a later one.
 */
const SERVED: { sitemap: string[]; legacy: string[] } = JSON.parse(
	readFileSync(new URL("./served-paths.json", import.meta.url), "utf8"),
);

/** A move answers permanently; a page such as `/auth/` may send a reader on. */
const REDIRECT = [301, 302, 303, 307, 308];
const MAX_HOPS = 3;
const BATCH = 32;

/** The docs and the learn posts. */
const isDocs = (path: string) =>
	/^(?:\/(?:de|es|fr|ja|ko|pt|ru|zh))?\/(?:docs|learn)\//.test(path);

interface Landing {
	path: string;
	/** The redirects it took. */
	hops: string[];
	status: number;
}

/** Follows a path's redirects by hand, so each hop is counted. */
const land = async (
	request: APIRequestContext,
	path: string,
): Promise<Landing> => {
	const hops: string[] = [];
	let at = path;
	for (;;) {
		const response = await request.get(at, { maxRedirects: 0 });
		const location = response.headers().location;
		if (!(REDIRECT.includes(response.status()) && location)) {
			return { path, hops, status: response.status() };
		}
		at = new URL(location, "http://localhost").pathname;
		hops.push(at);
		if (hops.length > MAX_HOPS) {
			return { path, hops, status: response.status() };
		}
	}
};

const inBatches = async <T, U>(
	items: readonly T[],
	each: (item: T) => Promise<U>,
): Promise<U[]> => {
	const out: U[] = [];
	for (let index = 0; index < items.length; index += BATCH) {
		out.push(
			...(await Promise.all(items.slice(index, index + BATCH).map(each))),
		);
	}
	return out;
};

test.describe.configure({ timeout: 300_000 });

// Kills a move that strands an old link: a page that no longer answers, a
// redirect to a page that does not exist, and a docs or learn path that takes
// more than one hop to land.
test("every path the site served before the move lands on a page", async ({
	request,
}) => {
	const paths = [...SERVED.sitemap, ...SERVED.legacy];
	const landings = await inBatches(paths, (path) => land(request, path));
	const stranded = landings
		.filter(
			(landing) =>
				landing.status !== 200 ||
				(isDocs(landing.path) && landing.hops.length > 1),
		)
		.map(
			({ path, hops, status }) =>
				`${path} -> ${[...hops, String(status)].join(" -> ")}`,
		);
	expect(stranded).toEqual([]);
});

/** The Markdown twin of a page's path, in both of its forms. */
const twins = (path: string) => [
	`${path.replace(/\/$/, "")}.md`,
	`${path}index.md`,
];

/** Where a path redirects in one hop, if it does. */
const hop = async (request: APIRequestContext, path: string) => {
	const response = await request.get(path, { maxRedirects: 0 });
	const location = response.headers().location;
	return REDIRECT.includes(response.status()) && location
		? new URL(location, "http://localhost").pathname
		: undefined;
};

// Kills a redirect that drops the twin: an old docs or learn path asked for
// as Markdown must land on the new page's Markdown, in the same form, and a
// path that did not move must not redirect as Markdown.
test("every moved docs and learn path redirects its Markdown twin to the new page's twin", async ({
	request,
}) => {
	const pages = SERVED.sitemap.filter(isDocs);
	const moves = await inBatches(pages, async (path) => ({
		path,
		to: await hop(request, path),
	}));
	const pairs = moves.flatMap(({ path, to }) =>
		twins(path).map((twin, form) => ({
			twin,
			expected: to === undefined ? undefined : twins(to)[form],
		})),
	);
	const wrong = (
		await inBatches(pairs, async ({ twin, expected }) => {
			const at = await hop(request, twin);
			return at === expected
				? undefined
				: `${twin} -> ${at ?? "no redirect"}, expected ${expected ?? "no redirect"}`;
		})
	).filter((line) => line !== undefined);
	expect(wrong).toEqual([]);
});

const LOCALES = ["", "/de", "/es", "/fr", "/ja", "/ko", "/pt", "/ru", "/zh"];

// Kills a row of the table, such as a path that a reader guesses, that sends
// any locale's reader to a page or an anchor that does not exist, or takes more
// than one hop to land.
test("every move in the table lands on a page and its anchor, in every locale", async ({
	request,
}) => {
	const moves = LOCALES.flatMap((lang) =>
		Object.entries(MOVES).map(([from, to]) => ({
			from: `${lang}${from}`,
			to: `${lang}${to}`,
		})),
	);
	const wrong = (
		await inBatches(moves, async ({ from, to }) => {
			const moved = await request.get(from, { maxRedirects: 0 });
			const { location } = moved.headers();
			if (!(REDIRECT.includes(moved.status()) && location === to)) {
				return `${from} -> ${location ?? moved.status()}, expected ${to}`;
			}
			const [path = "", anchor] = to.split("#");
			const landed = await request.get(path, { maxRedirects: 0 });
			if (landed.status() !== 200) {
				return `${from} -> ${to} -> ${landed.status()}`;
			}
			return anchor && !(await landed.text()).includes(` id="${anchor}"`)
				? `${from} -> ${to} (no anchor)`
				: undefined;
		})
	).filter((line) => line !== undefined);
	expect(wrong).toEqual([]);
});
