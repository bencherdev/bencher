import type { APIRequestContext } from "@playwright/test";
import { MAX_SECTION, twins } from "./docs";
import { expect, seed, test } from "./fixtures";

/** The most characters that `read_docs` returns. */
const MAX_READ = 48_000;

/** A call of a docs tool with no credential: its Markdown, which is all it returns. */
const call = async (request: APIRequestContext, name: string, args: object) => {
	const response = await request.post(`${seed.api_url}/mcp`, {
		data: {
			jsonrpc: "2.0",
			id: 1,
			method: "tools/call",
			params: { name, arguments: args },
		},
	});
	expect(response.status(), name).toBe(200);
	const { result } = await response.json();
	expect(result.isError ?? false, JSON.stringify(result)).toBe(false);
	expect(result.structuredContent).toBeUndefined();
	expect(result.content).toHaveLength(1);
	return result.content[0].text as string;
};

// Kills a docs tool that answers with anything but what the search and the
// Markdown twins of the same console do, in English or in another language,
// and a section that the search finds and `read_docs` cannot.
test("the MCP server's docs tools return the search's sections and the twins", async ({
	request,
}) => {
	const absolute = (markdown: string) =>
		markdown.replaceAll("](/", `](${seed.console_url}/`);
	const text = async (path: string) =>
		absolute(await (await request.get(path)).text());
	for (const [lang, query] of [
		["en", "threshold metric"],
		// Its best section sits in a list item.
		["en", "api-volume"],
		// Its sections each miss a word.
		["en", "threshold zorbtrix"],
		["de", "schwellenwert"],
	] as const) {
		const answer = await request.get(
			`/.well-known/search?q=${encodeURIComponent(query)}&lang=${lang}`,
			{ headers: { Accept: "application/json" } },
		);
		const { hits } = await answer.json();
		expect(hits.length).toBeGreaterThan(1);
		let rest = await call(request, "search_docs", { query, lang });
		for (const { path, title, heading, markdown, missing } of hits) {
			const url = `${seed.console_url}${path}`;
			const name = heading ? `${title}: ${heading}` : title;
			const whole = absolute(markdown).trimEnd();
			const misses = missing.length
				? `Missing words: ${missing.map((word) => `\`${word}\``).join(", ")}\n\n`
				: "";
			const link = `[${name}](${url})\n\n${misses}`;
			expect(rest.startsWith(link), `${link}${rest.slice(0, 200)}`).toBe(true);
			rest = rest.slice(link.length);
			if ([...whole].length > MAX_SECTION) {
				const at = rest.indexOf("\n\n**This section is cut.** ");
				expect(at, path).toBeGreaterThan(0);
				const all = [...whole].length;
				const part = [...rest.slice(0, at)].length;
				expect(part).toBeLessThanOrEqual(MAX_SECTION);
				const end = `\n\n**This section is cut.** ${all - part} of its ${all} characters are left out. \`read_docs\` returns all of it: ${url}`;
				expect(rest.slice(at, at + end.length)).toBe(end);
				rest = rest.slice(at + end.length);
			} else {
				expect(rest.startsWith(whole), path).toBe(true);
				rest = rest.slice(whole.length);
			}
			rest = rest.replace(/^\n\n---\n\n/, "");

			const { pathname, hash } = new URL(url);
			const twin = await text(twins(pathname)[0]);
			const read = await call(request, "read_docs", { url });
			if (hash) {
				expect(twin).toContain(read);
				expect(read.split("\n")[0]).toContain(`{${decodeURIComponent(hash)}}`);
			} else if ([...twin.trimEnd()].length <= MAX_READ) {
				expect(read).toBe(twin.trimEnd());
			}
		}
		expect(rest).toBe("");
	}
	const section = await call(request, "read_docs", {
		url: "/docs/harnesses/go/",
	});
	expect(section).toMatch(
		`This page moved to ${seed.console_url}/docs/harnesses/#go\n\n`,
	);
	expect(section.split("\n")[2]).toContain("{#go}");
});

// Kills a long page that a client keeps from its model, one that loses a section
// with no word of it, and a section it names that cannot be read.
test("a long page is cut at a section, and names each one it leaves out", async ({
	request,
}) => {
	const url = "/docs/guides/github-actions/";
	const twin = await (await request.get(twins(url)[0])).text();
	const read = await call(request, "read_docs", { url });
	expect([...read].length).toBeLessThanOrEqual(MAX_READ);
	const [part = "", rest = ""] = read.split("\n\n---\n\n**This page is cut.**");
	const left = [...rest.matchAll(/^- `(#.+)`$/gm)].map(([, anchor]) => anchor);
	const headings = [...twin.matchAll(/^ *(?:- )?#+ .*? \{(#[^}]+)\}/gm)].map(
		([, anchor]) => anchor,
	);
	expect(left.length).toBeGreaterThan(0);
	expect(headings.filter((anchor) => !part.includes(`{${anchor}}`))).toEqual(
		left,
	);
	const next = await call(request, "read_docs", { url: `${url}${left[0]}` });
	expect(next.split("\n")[0]).toContain(`{${left[0]}}`);
});
