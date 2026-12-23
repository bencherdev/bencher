import { existsSync, readdirSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { Language, defaultLang } from "../../i18n/ui";
import { harnessStrings } from "./harnesses/harnesses";
import * as labels from "./labels";
import { apiStrings } from "./reference/api";
import { cliStrings } from "./reference/cli";
import { errorCodes, fixesOf } from "./reference/errors";
import { type Source, sourceFile } from "./reference/source";

const LOCALES = Object.values(Language).filter((lang) => lang !== defaultLang);

const STRINGS: Record<Source, () => Set<string>> = {
	cli: cliStrings,
	api: apiStrings,
	harnesses: harnessStrings,
	errors: () => new Set(errorCodes().map((entry) => entry.cause)),
};

const CONTENT = new URL("../../content/", import.meta.url);
const WRITTEN = [
	"docs-start",
	"docs-guides",
	"docs-concepts",
	"docs-harnesses",
	"docs-reference",
	"docs-api",
	"docs-agents",
];

const pagesOf = (collection: string, lang: Language) =>
	readdirSync(new URL(`${collection}/${lang}/`, CONTENT), { recursive: true })
		.map(String)
		.filter((file) => file.endsWith(".mdx"))
		.sort();

describe.each(LOCALES)("%s", (lang) => {
	test.each(Object.keys(STRINGS) as Source[])(
		"translates every %s string",
		(source) => {
			const file = sourceFile(lang, source) ?? {};
			const english = [...STRINGS[source]()];
			const missing = english.filter((text) => !file[text]?.trim());
			expect(missing).toEqual([]);
		},
	);

	test.each(Object.keys(STRINGS) as Source[])(
		"keeps no stale %s string",
		(source) => {
			const english = STRINGS[source]();
			const stale = Object.keys(sourceFile(lang, source) ?? {}).filter(
				(text) => !english.has(text),
			);
			expect(stale).toEqual([]);
		},
	);

	test("has a fix for every error code and no other", () => {
		const fixes = fixesOf(lang) ?? {};
		const codes = errorCodes().map((entry) => entry.code);
		expect(codes.filter((code) => !fixes[code]?.trim())).toEqual([]);
		expect(Object.keys(fixes).filter((code) => !codes.includes(code))).toEqual(
			[],
		);
	});

	test.each(WRITTEN)("has every %s page", (collection) => {
		expect(existsSync(new URL(`${collection}/${lang}/`, CONTENT))).toBe(true);
		expect(pagesOf(collection, lang)).toEqual(pagesOf(collection, defaultLang));
	});

	test("has every label", () => {
		const missing = Object.entries(labels)
			.filter(
				([, label]) =>
					typeof label === "function" && !String(label(lang) ?? "").trim(),
			)
			.map(([name]) => name);
		expect(missing).toEqual([]);
	});
});

test("English has a fix for every error code", () => {
	const fixes = fixesOf(defaultLang) ?? {};
	const missing = errorCodes()
		.map((entry) => entry.code)
		.filter((code) => !fixes[code]?.trim());
	expect(missing).toEqual([]);
});
