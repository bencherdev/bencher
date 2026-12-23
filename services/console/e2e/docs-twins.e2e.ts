import { readFileSync } from "node:fs";
import { twins } from "./docs";
import { expect, test } from "./fixtures";

/** The files the console's build wrote, which the suite serves. */
const CLIENT = new URL("../dist/client/", import.meta.url);

// The docs home, a page, a page in another language, a post, and a page with a
// folder of its own. The server treats each twin alike, and `npm run built`
// reads what every one of them says.
const PAGES = [
	"/docs/",
	"/docs/concepts/thresholds/",
	"/de/docs/concepts/thresholds/",
	"/learn/benchmarking/rust/criterion/",
	"/docs/harnesses/rust/criterion/",
];

// Kills a twin served as anything but Markdown, one with no canonical link to
// its page, which a search engine would then rank beside it, and one that is
// not the file the build wrote.
test("a page's Markdown twin is served as Markdown, with a canonical link to its page", async ({
	request,
}) => {
	for (const path of PAGES) {
		for (const twin of twins(path)) {
			const response = await request.get(twin, { maxRedirects: 0 });
			expect(response.status(), twin).toBe(200);
			const { "content-type": type, link } = response.headers();
			expect(type, twin).toMatch(/^text\/markdown/);
			expect(link, twin).toBe(`<https://bencher.dev${path}>; rel="canonical"`);
			expect(await response.text(), twin).toBe(
				readFileSync(new URL(`.${twin}`, CLIENT), "utf8"),
			);
		}
	}
});
