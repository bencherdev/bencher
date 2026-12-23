// Plain JavaScript, since `astro.config.mjs` loads it before anything compiles.
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { basename, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { buildIndex } from "../search/terms.mjs";
import { pageSections } from "./sections.mjs";

export const LOCALES = ["de", "en", "es", "fr", "ja", "ko", "pt", "ru", "zh"];

/** The docs' sections, in the tab row's order. */
export const SECTIONS = [
	"start",
	"guides",
	"concepts",
	"harnesses",
	"reference",
	"api",
	"agents",
];

/** Where in the client build each locale's index is written, as `<lang>.json`. */
export const SEARCH_DIR = "_search";

/** A built page's path, locale, and section, or undefined for a page search leaves out. */
export const pageOf = (file) => {
	const parts = file.split(sep).slice(0, -1);
	const lang =
		LOCALES.includes(parts[0]) && parts[0] !== "en" ? parts.shift() : "en";
	const [area, section] = parts;
	const path = `/${file.split(sep).slice(0, -1).join("/")}/`;
	if (area === "docs" && SECTIONS.includes(section)) {
		return { path, lang, section };
	}
	if (area === "learn" && parts.length > 1) {
		return { path, lang, section: "learn" };
	}
	return undefined;
};

/**
 * Write the search index: each locale's docs and learn pages, cut into their
 * sections as Markdown, read from the built pages, indexed, and written beside
 * them as a static file, which the search endpoint (`/.well-known/search`) reads from
 * the Worker's assets on Bencher Cloud and from disk on Node
 * (`src/next/docs/search/searchRuntime*.ts`).
 *
 * @returns {import("astro").AstroIntegration}
 */
const searchIndex = () => {
	/** @type {URL | undefined} */
	let clientDir;
	return {
		name: "bencher-search-index",
		hooks: {
			"astro:config:setup": ({ config, updateConfig }) => {
				const server = fileURLToPath(config.build.server);
				const client = fileURLToPath(config.build.client);
				updateConfig({
					vite: {
						define: {
							__BENCHER_SEARCH__: JSON.stringify({
								server: basename(server),
								client: relative(server, client),
								dir: SEARCH_DIR,
							}),
						},
						resolve: {
							alias:
								config.adapter?.name === "@astrojs/cloudflare"
									? [
											{
												find: /^\.\/searchRuntime$/,
												replacement: fileURLToPath(
													new URL(
														"../search/searchRuntime.cloudflare.ts",
														import.meta.url,
													),
												),
											},
										]
									: [],
						},
					},
				});
			},
			"astro:config:done": ({ config }) => {
				clientDir = config.build.client;
			},
			"astro:build:done": async ({ logger }) => {
				if (!clientDir) {
					return;
				}
				const client = fileURLToPath(clientDir);
				/** @type {Record<string, import("./sections.mjs").Section[]>} */
				const indexes = Object.fromEntries(LOCALES.map((lang) => [lang, []]));
				for (const file of await htmlFiles(client)) {
					const page = pageOf(relative(client, file));
					if (page) {
						indexes[page.lang]?.push(
							...pageSections(
								await readFile(file, "utf8"),
								page.path,
								page.section,
							),
						);
					}
				}
				await mkdir(join(client, SEARCH_DIR), { recursive: true });
				for (const lang of LOCALES) {
					// Built here, so a server only parses it.
					await writeFile(
						join(client, SEARCH_DIR, `${lang}.json`),
						JSON.stringify(buildIndex(indexes[lang] ?? [], lang)),
					);
					logger.info(`${lang}: ${indexes[lang]?.length ?? 0} sections`);
				}
			},
		},
	};
};

export default searchIndex;

/** @param {string} dir */
const htmlFiles = async (dir) =>
	(await readdir(dir, { recursive: true, withFileTypes: true }))
		.filter((entry) => entry.isFile() && entry.name === "index.html")
		.map((entry) => join(entry.parentPath, entry.name));
