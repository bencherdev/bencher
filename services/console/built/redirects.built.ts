import { expect, test } from "vitest";
import { SERVED, isDocs, twins } from "../e2e/docs";
import MOVES from "../src/next/docs/moves.json" with { type: "json" };
import { redirectOf } from "../src/next/docs/redirects";
import { LOCALES, fileOf, idsIn, isRedirectPage, read } from "./site";

const PAGES = SERVED.sitemap.filter(isDocs);

const pageOf = (to: string) => to.replace(/#.*$/, "");

/** What is wrong with where a path redirects, if anything: it must land on a file, in one hop. */
const stray = (to: string | undefined) => {
	if (to === undefined) {
		return "no page and no redirect";
	}
	if (!fileOf(pageOf(to))) {
		return `${to}, which has no file`;
	}
	const again = redirectOf(pageOf(to));
	return again === undefined ? undefined : `${to}, which moves to ${again}`;
};

// Kills a move that strands an old link: a page that is gone with no redirect,
// a redirect to a page that does not exist, and a path that takes more than
// one hop to land.
test("every docs and learn path the site served before the move lands on a page", () => {
	const paths = [...PAGES, ...SERVED.legacy];
	expect(paths.length).toBeGreaterThan(1000);
	const stranded = paths.flatMap((path) => {
		const fault = fileOf(path) ? undefined : stray(redirectOf(path));
		return fault ? [`${path} -> ${fault}`] : [];
	});
	expect(stranded).toEqual([]);
});

// Kills a redirect that drops the twin: an old docs or learn path asked for
// as Markdown must land on the new page's Markdown, in the same form, and a
// path that did not move must not redirect as Markdown.
test("every moved docs and learn path redirects its Markdown twin to the new page's twin", () => {
	expect(PAGES.length).toBeGreaterThan(800);
	const wrong = PAGES.flatMap((path) => {
		const to = redirectOf(path);
		return twins(path).flatMap((twin, form) => {
			const expected = to && twins(to)[form];
			const at = redirectOf(twin);
			if (at !== expected) {
				return [
					`${twin} -> ${at ?? "no redirect"}, expected ${expected ?? "no redirect"}`,
				];
			}
			return expected && !fileOf(pageOf(expected))
				? [`${twin} -> ${expected}, which has no file`]
				: [];
		});
	});
	expect(wrong).toEqual([]);
});

const ids = new Map<string, Set<string>>();
/** The ids on a built page. */
const idsOf = (path: string) => {
	const known = ids.get(path) ?? idsIn(read(path) ?? "");
	ids.set(path, known);
	return known;
};

// Kills a row of the table, such as a path that a reader guesses, that sends
// any locale's reader to a page or an anchor that does not exist, or takes more
// than one hop to land, and a file left at an old path, which a server sends
// in place of the redirect.
test("every move in the table lands on a page and its anchor, in every locale and form", () => {
	const moves = Object.entries(MOVES);
	expect(moves.length).toBeGreaterThan(100);
	const wrong = LOCALES.flatMap((lang) =>
		moves.flatMap(([old, target]) => {
			const [path, to] = [`${lang}${old}`, `${lang}${target}`];
			const forms: [string, string][] = [[path, to]];
			for (const [form, twin] of twins(path).entries()) {
				forms.push([twin, twins(to)[form] ?? ""]);
			}
			const faults = forms.flatMap(([from, expected]) => {
				const at = redirectOf(from);
				const fault = fileOf(from)
					? "a file hides the redirect"
					: at === expected
						? stray(at)
						: `${at ?? "no redirect"}, expected ${expected}`;
				return fault ? [`${from} -> ${fault}`] : [];
			});
			const [page = "", anchor] = to.split("#");
			if (isRedirectPage(read(page) ?? "")) {
				faults.push(`${path} -> ${to}, which only sends the reader on`);
			}
			return anchor && !idsOf(page).has(anchor)
				? [...faults, `${path} -> ${to} (no anchor)`]
				: faults;
		}),
	);
	expect(wrong).toEqual([]);
});
