import { readdirSync, readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { links, local, sectionIndexes, twins } from "../e2e/docs";
import { fileOf, isRedirectPage, read, sitemapPages } from "./site";

const texts = new Map<string, string>();
/** A built file's text, read once. */
const get = (path: string) => {
	const text = texts.get(path) ?? read(path);
	if (text === undefined) {
		throw new Error(`No file at ${path}`);
	}
	texts.set(path, text);
	return text;
};

/** The other languages, which each index names in 1 line. */
const languagesOf = (index: string) => {
	const [line = ""] = /^Every page is also in .*$/m.exec(index) ?? [];
	return [...line.matchAll(/`([a-z]{2})`/g)].map(([, lang]) => lang ?? "");
};

// Kills an English page that an agent cannot reach from an index, a list that
// stands for pages it does not link, a language line that is not true of each
// page, and a full file that drops a page.
test("every English twin is in an index or in a list it links, in each language it names, and in llms-full.txt", () => {
	const body = get("/llms.txt");
	const languages = languagesOf(body);
	expect(languages).toEqual(["de", "es", "fr", "ja", "ko", "pt", "ru", "zh"]);
	const listed = new Set<string>();
	for (const section of links(sectionIndexes(body)).map(local)) {
		const index = get(section);
		expect(languagesOf(index), section).toEqual(languages);
		for (const line of index.split("\n").filter((each) => /^- \[/.test(each))) {
			const [twin = ""] = links(line).map(local);
			listed.add(twin);
			const more = Number(
				/\((\d+) more pages, each at `[^`]+`\)$/.exec(line)?.[1] ?? 0,
			);
			if (more > 0) {
				const under = links(get(twin))
					.map(local)
					.filter((each) => each.startsWith(twin.replace(/\.md$/, "/")));
				expect(new Set(under).size, twin).toBe(more);
				for (const each of under) {
					listed.add(each);
				}
			}
		}
	}
	expect(listed.size).toBeGreaterThan(400);
	const full = get("/llms-full.txt");
	expect(full.match(/\*\*For agents\.\*\*/g)?.length).toBe(1);

	const missing: string[] = [];
	const english = sitemapPages().filter((page) => !/^\/[a-z]{2}\//.test(page));
	expect(english.length).toBeGreaterThan(400);
	for (const page of english) {
		const [twin] = twins(page);
		if (
			!(listed.has(twin) || page === "/docs/") &&
			!isRedirectPage(get(page))
		) {
			missing.push(`${twin}: in no index`);
		}
	}
	for (const twin of listed) {
		if (!fileOf(twin)) {
			missing.push(`${twin}: no file`);
			continue;
		}
		const [, url] = /\nurl: "([^"]+)"\n/.exec(get(twin)) ?? [];
		if (!full.includes(`\nurl: "${url}"\n`)) {
			missing.push(`${twin}: not in llms-full.txt`);
		}
		for (const lang of languages) {
			const path = `/${lang}${twin}`;
			const [, locale] = /\nlocale: "([^"]+)"\n/.exec(read(path) ?? "") ?? [];
			if (locale !== lang) {
				missing.push(`${path}: ${fileOf(path) ? locale : "no file"}`);
			}
		}
	}
	expect(missing).toEqual([]);
});

// Kills a build without the steps that the setup's prompt sends an agent to, or with a file of the
// skill that one of them links left out.
test("each file of the Bencher skill is beside the others, and llms.txt names the setup's steps", () => {
	const dir = new URL(
		"../../../plugins/bencher/skills/bencher/",
		import.meta.url,
	);
	const files = readdirSync(dir);
	expect(files).toContain("setup.md");
	for (const file of files) {
		expect(get(`/.well-known/agent-skills/bencher/${file}`), file).toBe(
			readFileSync(new URL(file, dir), "utf8"),
		);
	}
	expect(links(get("/llms.txt")).map(local)).toContain(
		"/.well-known/agent-skills/bencher/setup.md",
	);
});
