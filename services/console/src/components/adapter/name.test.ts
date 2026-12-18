import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { Language } from "../../i18n/ui";
import { Adapter } from "../../types/bencher";
import { adapterDocsUrl } from "./name";

const GROUP_RS = new URL(
	"../../../../../lib/bencher_comment/src/group.rs",
	import.meta.url,
);

/** Each adapter's docs page as the pull request comment links it. */
const commentPages = () => {
	const source = readFileSync(GROUP_RS, "utf8");
	const body = source.slice(source.indexOf("fn adapter_docs("));
	const pages = new Map<string, string>();
	for (const [, adapters, harness] of body.matchAll(
		/((?:\|?\s*Adapter::\w+\s*)+)=>\s*\{?\s*\("[^"]+",\s*(?:None|Some\("([^"]+)"\))\)/g,
	)) {
		for (const [, name] of (adapters ?? "").matchAll(/Adapter::(\w+)/g)) {
			pages.set(
				name ?? "",
				harness ? `harnesses/${harness}/` : "concepts/adapters/",
			);
		}
	}
	return pages;
};

describe("adapterDocsUrl", () => {
	// Kills a page that drifts from the comment's link, or an adapter whose
	// link goes to another harness.
	test("links the page the comment links, for every adapter", () => {
		const pages = commentPages();
		expect([...pages.keys()].sort()).toEqual(Object.keys(Adapter).sort());
		for (const [name, page] of pages) {
			expect(
				adapterDocsUrl(Language.en, Adapter[name as keyof typeof Adapter]),
			).toBe(`/docs/${page}`);
		}
	});

	// Kills a link that sends a reader of a translated page to the English one.
	test("keeps the reader's language", () => {
		expect(adapterDocsUrl(Language.de, Adapter.RustDivan)).toBe(
			"/de/docs/harnesses/rust/divan/",
		);
	});
});
