import type { APIRequestContext } from "@playwright/test";
import MOVES from "../src/next/docs/moves.json" with { type: "json" };
import { redirectOf } from "../src/next/docs/redirects";
import { SERVED, isDocs, twins } from "./docs";
import { expect, test } from "./fixtures";

/** A move answers permanently; a page such as `/auth/` may send a reader on. */
const REDIRECT = [301, 302, 303, 307, 308];
const MAX_HOPS = 3;
const BATCH = 32;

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

// Kills a page outside the docs, such as `/auth/github/`, that no longer answers.
test("every other path the site served before the docs moved lands on a page", async ({
	request,
}) => {
	const paths = SERVED.sitemap.filter((path) => !isDocs(path));
	expect(paths.length).toBeGreaterThan(20);
	const landings = await inBatches(paths, (path) => land(request, path));
	const stranded = landings
		.filter(({ status }) => status !== 200)
		.map(
			({ path, hops, status }) =>
				`${path} -> ${[...hops, String(status)].join(" -> ")}`,
		);
	expect(stranded).toEqual([]);
});

/** The locales that take the rows of the table in turn. */
const OTHERS = ["/es", "/fr", "/ja", "/ko", "/pt", "/ru", "/zh"];

/** An old path, and exactly where it moved. */
type Move = [from: string, to: string | undefined];

/** The requests for a row of the table. */
const requestsFor = ([from, to]: [string, string], row: number): Move[] => {
	const html = (lang: string): Move => [`${lang}${from}`, `${lang}${to}`];
	const twin = (lang: string, form: 0 | 1): Move => [
		twins(`${lang}${from}`)[form],
		twins(`${lang}${to}`)[form],
	];
	const other = OTHERS[row % OTHERS.length] ?? "";
	return [
		html(""),
		twin("", 0),
		twin("", 1),
		html("/de"),
		html(other),
		twin(other, row % 2 === 0 ? 0 : 1),
	];
};

// Kills a server that never reaches the redirect for a path, whether another
// route claims it, it asks for Markdown, or it is in another language, and one
// that answers with another status or drops the anchor. `npm run built` checks
// that each target is a page, in every locale.
test("the server redirects every move in the table, permanently and to the exact place", async ({
	request,
}) => {
	const moves = Object.entries(MOVES).flatMap(requestsFor);
	const german = SERVED.legacy
		.filter((path) => /^\/(?:docs|learn)\/de\//.test(path))
		.map((path): Move => [path, redirectOf(path)]);
	expect(moves.length).toBeGreaterThan(600);
	expect(german.length).toBeGreaterThan(40);
	const wrong = (
		await inBatches([...moves, ...german], async ([from, to]) => {
			const response = await request.get(from, { maxRedirects: 0 });
			const { location } = response.headers();
			return response.status() === 301 && location === to
				? undefined
				: `${from} -> ${response.status()} ${location}, expected 301 ${to}`;
		})
	).filter((line) => line !== undefined);
	expect(wrong).toEqual([]);
});
