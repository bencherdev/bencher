import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";
import { allLanguages, defaultLang } from "../../i18n/ui";
import * as labels from "./labels";

const DOCS = fileURLToPath(new URL(".", import.meta.url));

// Kills a docs label missing in a locale.
test("every docs label has a translation in each locale", () => {
	const missing = Object.entries(labels).flatMap(([name, label]) =>
		allLanguages.flatMap((lang) => {
			const text = (label as (lang: (typeof allLanguages)[number]) => string)(
				lang,
			);
			return typeof text === "string" && text.trim() ? [] : [`${name} ${lang}`];
		}),
	);
	expect(missing).toEqual([]);
});

const placeholders = (text: string): string =>
	(text.match(/\{[^}]*\}/g) ?? []).sort().join(" ");

// Kills a placeholder that a translation drops, spells its own way, or repeats, since most are filled in once.
test("every docs label has the placeholders of the English one in each locale", () => {
	const wrong = Object.entries(labels).flatMap(([name, label]) =>
		allLanguages
			.filter(
				(lang) =>
					placeholders(label(lang)) !== placeholders(label(defaultLang)),
			)
			.map((lang) => `${name} ${lang}: ${label(lang)}`),
	);
	expect(wrong).toEqual([]);
});

const chrome = (dir: string): string[] =>
	readdirSync(join(DOCS, dir), { withFileTypes: true }).flatMap((entry) => {
		const path = join(dir, entry.name);
		if (entry.isDirectory()) {
			return entry.name === "build" ? [] : chrome(path);
		}
		return /\.(?:astro|tsx)$/.test(entry.name) && !/\.test\./.test(entry.name)
			? [path]
			: [];
	});

// A word in the markup itself: a text node, or a label or name written whole.
const LITERAL =
	/(?:aria-label|label|placeholder|title)="([A-Za-z][^"]*)"|>\s*([A-Za-z][A-Za-z ,.&]*[A-Za-z.])\s*</g;

// Kills a label written in English into the docs' chrome, which every locale would show.
test("the docs' chrome writes no label of its own outside the labels", () => {
	expect(
		chrome(".").flatMap((path) =>
			[...readFileSync(join(DOCS, path), "utf8").matchAll(LITERAL)].map(
				([, attribute, text]) => `${path}: ${attribute ?? text}`,
			),
		),
	).toEqual([]);
});
