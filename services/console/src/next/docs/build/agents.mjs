// The agent layer's files, written beside the built pages. Plain JavaScript,
// since `astro.config.mjs` loads it before anything compiles.
import { readFileSync } from "node:fs";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { loadEnv } from "vite";
import { agentBlock } from "./block.mjs";
import {
	isRedirect,
	pageTwin,
	redirectTwin,
	redirected,
	targetOf,
	twinFiles,
} from "./twins.mjs";

/** The Mermaid source of each diagram a page draws, which its twin carries. */
const DIAGRAMS = new URL("../../../../diagrams/", import.meta.url);

/** @param {string} name */
const diagram = (name) =>
	/^[a-z-]+$/.test(name)
		? readFileSync(new URL(`${name}.mmd`, DIAGRAMS), "utf8")
		: "";

/** Whether a built page's path is a docs or learn page, in any locale. */
const AGENT_PAGE = /^\/(?:[a-z]{2}\/)?(?:docs|learn)\/(?:.*\/)?$/;

/**
 * Where a twin's links start: the site a Bencher Cloud build deploys to, its
 * `dev.` host for the dev deploy, or none on a self-hosted server, which
 * cannot know the address its readers use, so its links stay root-relative.
 *
 * @param {string} site The site's origin, as the Astro config names it.
 * @param {boolean} cloud
 * @param {string | undefined} cloudflareEnv
 */
export const siteOrigin = (site, cloud, cloudflareEnv) => {
	if (!cloud) {
		return "";
	}
	const url = new URL(site);
	if (cloudflareEnv) {
		url.hostname = `${cloudflareEnv}.${url.hostname}`;
	}
	return url.origin;
};

/** @param {string} dir */
const htmlFiles = async (dir) =>
	(await readdir(dir, { recursive: true, withFileTypes: true }))
		.filter((entry) => entry.isFile() && entry.name === "index.html")
		.map((entry) => join(entry.parentPath, entry.name));

/**
 * Write each docs and learn page's Markdown twin beside it, in every locale,
 * as `<page>.md` and `<page>/index.md`, each starting with the block for
 * agents (`build/block.mjs`). A twin is a static file: Bencher
 * Cloud serves it from the Worker's assets, and a self-hosted server from
 * disk, with no code of its own. The build fails when a page has a
 * component with no Markdown form, or when a redirect hides a twin.
 *
 * @returns {import("astro").AstroIntegration}
 */
const agentLayer = () => {
	/** @type {URL | undefined} */
	let clientDir;
	let origin = "";
	let site = "";
	/** @type {string[]} */
	let patterns = [];
	return {
		name: "bencher-agent-layer",
		hooks: {
			"astro:config:setup": ({ config, command }) => {
				const env = loadEnv(
					command === "build" ? "production" : "development",
					fileURLToPath(config.root),
					"",
				);
				const cloud =
					(process.env.IS_BENCHER_CLOUD ?? env.IS_BENCHER_CLOUD) === "true";
				site = new URL(config.site ?? "").origin;
				origin = siteOrigin(site, cloud, process.env.CLOUDFLARE_ENV);
			},
			"astro:config:done": ({ config }) => {
				clientDir = config.build.client;
				patterns = Object.keys(config.redirects);
			},
			"astro:build:done": async ({ logger }) => {
				if (!clientDir) {
					return;
				}
				const client = fileURLToPath(clientDir);
				/** @type {Map<string, string>} */
				const pages = new Map();
				/** @type {Map<string, string>} */
				const redirects = new Map();
				for (const file of await htmlFiles(client)) {
					const path = `/${relative(client, dirname(file)).split(sep).join("/")}/`;
					if (!AGENT_PAGE.test(path)) {
						continue;
					}
					const html = await readFile(file, "utf8");
					(isRedirect(html) ? redirects : pages).set(path, html);
				}
				// A page that only sends the reader on has a twin too, which links on;
				// one that sends them to Bencher Cloud has its twin there.
				const twinned = new Set([
					...pages.keys(),
					...[...redirects]
						.filter(([, html]) => !targetOf(html)?.startsWith(site))
						.map(([path]) => path),
				]);
				/** @type {Map<string, import("./twins.mjs").TwinMeta>} */
				const metas = new Map();
				// English first, so a translation with no date of its own takes its page's.
				const english = (/** @type {string} */ path) =>
					path.replace(/^\/[a-z]{2}(?=\/(?:docs|learn)\/)/, "");
				const order = [...pages.keys()].sort(
					(a, b) => Number(english(a) !== a) - Number(english(b) !== b),
				);
				for (const path of order) {
					const { markdown, meta } = pageTwin(pages.get(path) ?? "", {
						path,
						site,
						origin,
						diagram,
						pages: twinned,
						modified: metas.get(english(path))?.modified,
						block: agentBlock({ path, origin }),
					});
					metas.set(path, meta);
					for (const file of twinFiles(path)) {
						await mkdir(dirname(join(client, file)), { recursive: true });
						await writeFile(join(client, file), markdown);
					}
				}
				const titles = new Map(
					[...metas].map(([path, meta]) => [path, meta.title]),
				);
				for (const [path, html] of redirects) {
					const pointer = redirectTwin(html, { site, origin, titles });
					for (const file of pointer ? twinFiles(path) : []) {
						await mkdir(dirname(join(client, file)), { recursive: true });
						await writeFile(join(client, file), pointer ?? "");
					}
				}
				const hidden = redirected(
					[...pages.keys(), ...redirects.keys()]
						.flatMap(twinFiles)
						.map((file) => `/${file}`),
					patterns,
				);
				if (hidden.length > 0) {
					throw new Error(
						`A redirect in astro.config.mjs hides ${hidden.join(", ")} on Cloudflare; name each locale in its path`,
					);
				}
				logger.info(`${pages.size} twins, ${redirects.size} pages moved`);
			},
		},
	};
};

export default agentLayer;
