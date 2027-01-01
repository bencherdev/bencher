// The agent layer's files, written beside the built pages. Plain JavaScript,
// since `astro.config.mjs` loads it before anything compiles.
import { readFileSync } from "node:fs";
import { mkdir, readdir, readFile, writeFile } from "node:fs/promises";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { loadEnv } from "vite";
import { agentBlock } from "./block.mjs";
import {
	AI_CATALOG,
	aiCatalog,
	changelogFeed,
	mcpCard,
	skillArchive,
	skillFrontmatter,
	skillsIndex,
	withHeaders,
} from "./discovery.mjs";
import {
	groupPages,
	indexEntry,
	llmsFull,
	llmsIndex,
	railOf,
	sectionIndex,
} from "./llms.mjs";
import { hasTwin } from "./paths.mjs";
import { LOCALES, SECTIONS } from "./search.mjs";
import { pageSections } from "./sections.mjs";
import {
	isRedirect,
	pageAnchors,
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

/**
 * Load the twins' canonical link (`canonical.node.ts`) with the Node server,
 * whose adapter sends a static file with no way to add a header.
 *
 * @returns {import("vite").Plugin}
 */
const nodeCanonical = () => ({
	name: "bencher-node-canonical",
	transform: {
		filter: { id: /[\\/]@astrojs[\\/]node[\\/]dist[\\/]server\.js$/ },
		handler: (code) => ({
			code: `import ${JSON.stringify(fileURLToPath(new URL("../canonical.node.ts", import.meta.url)))};\n${code}`,
			map: null,
		}),
	},
});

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
	/** @type {URL | undefined} */
	let root;
	return {
		name: "bencher-agent-layer",
		hooks: {
			"astro:config:setup": ({ config, command, updateConfig }) => {
				const env = loadEnv(
					command === "build" ? "production" : "development",
					fileURLToPath(config.root),
					"",
				);
				const cloud =
					(process.env.IS_BENCHER_CLOUD ?? env.IS_BENCHER_CLOUD) === "true";
				site = new URL(config.site ?? "").origin;
				root = config.root;
				origin = siteOrigin(site, cloud, process.env.CLOUDFLARE_ENV);
				if (config.adapter?.name === "@astrojs/node") {
					updateConfig({ vite: { plugins: [nodeCanonical()] } });
				}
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
					if (!hasTwin(path)) {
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
				/** @type {Map<string, string>} */
				const markdowns = new Map();
				// English first, so a translation with no date of its own takes its page's.
				const english = (/** @type {string} */ path) =>
					path.replace(/^\/[a-z]{2}(?=\/(?:docs|learn)\/)/, "");
				const order = [...pages.keys()].sort(
					(a, b) => Number(english(a) !== a) - Number(english(b) !== b),
				);
				/** Each page's anchors, read when a link to an old path of the page needs them. @type {Map<string, ReadonlySet<string>>} */
				const anchors = new Map();
				const marked = (
					/** @type {string} */ path,
					/** @type {string} */ anchor,
				) => {
					const own = anchors.get(path) ?? pageAnchors(pages.get(path) ?? "");
					anchors.set(path, own);
					return own.has(anchor);
				};
				for (const path of order) {
					const { markdown, meta } = pageTwin(pages.get(path) ?? "", {
						path,
						site,
						origin,
						diagram,
						pages: twinned,
						modified: metas.get(english(path))?.modified,
						block: agentBlock({ path, origin }),
						marked,
					});
					metas.set(path, meta);
					if (english(path) === path) {
						markdowns.set(path, markdown);
					}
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
				const discovery = await writeDiscovery({
					client,
					root,
					site,
					origin,
					pages,
					metas,
				});
				await writeIndexes({
					client,
					site,
					origin,
					pages,
					metas,
					markdowns,
					discovery,
				});
			},
		},
	};
};

export default agentLayer;

/** Write a file under the client build, with its folders. @param {string} client @param {string} file @param {string | Buffer} body */
const write = async (client, file, body) => {
	await mkdir(dirname(join(client, file)), { recursive: true });
	await writeFile(join(client, file), body);
};

const SKILLS = ".well-known/agent-skills/";
/** The Agent Skills index, at its path and at its first version's. */
const SKILLS_INDEXES = [`${SKILLS}index.json`, ".well-known/skills/index.json"];
const FEED = "/changelog.atom";

/**
 * Write the discovery files: the Bencher plugin's skills as archives, each of
 * their files, and their index, the changelog's Atom feed, and on Bencher Cloud the AI Catalog
 * with the MCP server card and the headers. Each one's line in `/llms.txt` is
 * returned, with the API catalog's, which a server route answers.
 *
 * @param {{
 *   client: string,
 *   root: URL | undefined,
 *   site: string,
 *   origin: string,
 *   pages: ReadonlyMap<string, string>,
 *   metas: ReadonlyMap<string, import("./twins.mjs").TwinMeta>,
 * }} build
 */
const writeDiscovery = async ({ client, root, site, origin, pages, metas }) => {
	/** @type {{ label: string, path: string, about: string }[]} */
	const lines = [];
	const skillsDir = new URL("../../plugins/bencher/skills/", root);
	const skills = [];
	for (const entry of await readdir(skillsDir, { withFileTypes: true })) {
		if (!entry.isDirectory()) {
			continue;
		}
		const dir = fileURLToPath(new URL(`${entry.name}/`, skillsDir));
		const files = await Promise.all(
			(await readdir(dir, { recursive: true, withFileTypes: true }))
				.filter((file) => file.isFile())
				.map(async (file) => {
					const path = join(file.parentPath, file.name);
					return {
						name: relative(dir, path).split(sep).join("/"),
						data: await readFile(path),
					};
				}),
		);
		const skill = files.find((file) => file.name === "SKILL.md");
		const { name, description } = skillFrontmatter(String(skill?.data ?? ""));
		const archive = skillArchive(files);
		const served = `${SKILLS}${name}.tar.gz`;
		await write(client, served, archive);
		// Beside each other, so the links between them work for an agent that reads one.
		for (const file of files) {
			await write(client, `${SKILLS}${name}/${file.name}`, file.data);
		}
		skills.push({ name, description, url: `/${served}`, archive });
	}
	const index = `${JSON.stringify(skillsIndex(skills), null, "\t")}\n`;
	for (const file of SKILLS_INDEXES) {
		await write(client, file, index);
	}
	lines.push(
		{
			label: "Skills",
			path: `/${SKILLS_INDEXES[0]}`,
			about: "the Bencher plugin's skills",
		},
		{
			label: "Set up a repository",
			path: `/${SKILLS}bencher/setup.md`,
			about: "each step, for an agent with a shell",
		},
		{
			label: "API catalog",
			path: "/.well-known/api-catalog",
			about: "the REST API and its OpenAPI description (RFC 9727)",
		},
	);

	const changelog = [...pages.keys()].find((path) =>
		/^\/docs\/(?:.*\/)?changelog\/$/.test(path),
	);
	if (changelog) {
		const feedSite = origin || site;
		await write(
			client,
			FEED.slice(1),
			changelogFeed({
				sections: pageSections(pages.get(changelog) ?? "", changelog, ""),
				site: feedSite,
				feed: `${feedSite}${FEED}`,
				updated: metas.get(changelog)?.modified ?? "",
			}),
		);
		lines.push({ label: "Changelog feed", path: FEED, about: "Atom" });
	}

	if (origin) {
		const { version } = JSON.parse(
			await readFile(new URL("package.json", root), "utf8"),
		);
		const card = mcpCard({ version, site, env: process.env.CLOUDFLARE_ENV });
		await write(
			client,
			AI_CATALOG.slice(1),
			`${JSON.stringify(aiCatalog({ card, site }), null, "\t")}\n`,
		);
		lines.push({
			label: "AI Catalog",
			path: AI_CATALOG,
			about: "the Bencher MCP server's card",
		});
		const headers = join(client, "_headers");
		const existing = await readFile(headers, "utf8").catch(() => "");
		await writeFile(headers, withHeaders(existing, site));
	}
	return lines;
};

/**
 * Write the twins' indexes: each docs section's `llms.txt` in its sidebar's
 * order, every learn post's, `/llms.txt` over them, and `/llms-full.txt`
 * with every English twin. Each section's name and its pages' order come from
 * its built sidebar. The build stops on a section with no pages, and on an
 * English page with no page in another language, since the indexes link the
 * English pages alone.
 *
 * @param {{
 *   client: string,
 *   site: string,
 *   origin: string,
 *   pages: ReadonlyMap<string, string>,
 *   metas: ReadonlyMap<string, import("./twins.mjs").TwinMeta>,
 *   markdowns: ReadonlyMap<string, string>,
 *   discovery: readonly { label: string, path: string, about: string }[],
 * }} build
 */
const writeIndexes = async ({
	client,
	site,
	origin,
	pages,
	metas,
	markdowns,
	discovery,
}) => {
	const englishPaths = [...markdowns.keys()].sort();
	const languages = LOCALES.filter((lang) => lang !== "en");
	const untranslated = englishPaths.filter(
		(path) => !languages.every((lang) => pages.has(`/${lang}${path}`)),
	);
	if (untranslated.length > 0) {
		throw new Error(
			`The indexes say that every page is in every language, and these are not: ${untranslated.join(", ")}`,
		);
	}
	const entry = (/** @type {string} */ path, /** @type {number} */ links = 0) =>
		indexEntry({
			path,
			meta: /** @type {import("./twins.mjs").TwinMeta} */ (metas.get(path)),
			origin,
			links,
		});
	const title = (/** @type {string} */ path) => metas.get(path)?.title ?? "";
	/** @type {{ label: string, path: string, about: string }[]} */
	const sections = [];
	/** @type {string[]} */
	const full = [];
	for (const id of SECTIONS) {
		const own = `/docs/${id}/`;
		const paths = englishPaths.filter((path) => path.startsWith(own));
		const rail = paths
			.map((path) => railOf(pages.get(path) ?? ""))
			.find((found) => found !== undefined);
		if (!rail) {
			throw new Error(`${own}: no page of this section has a sidebar`);
		}
		const groups = groupPages(rail.groups, paths);
		// A page that lists the pages under it stands for them, as the errors' does.
		const under = (/** @type {string} */ list) =>
			paths.filter((path) => path !== list && path.startsWith(list));
		const hidden = new Set(rail.lists.flatMap(under));
		await write(
			client,
			`docs/${id}/llms.txt`,
			sectionIndex({
				title: rail.name,
				languages,
				groups: groups.map((group) => ({
					label: group.label,
					entries: group.paths
						.filter((path) => !hidden.has(path))
						.map((path) =>
							entry(path, rail.lists.includes(path) ? under(path).length : 0),
						),
				})),
			}),
		);
		sections.push({
			label: rail.name,
			path: `${own}llms.txt`,
			// Its groups, then its pages of no group at the section's own level.
			about: [
				...groups.flatMap((group) => group.label ?? []),
				...groups
					.filter((group) => !group.label)
					.flatMap((group) => group.paths)
					.filter((path) => /^[^/]+\/$/.test(path.slice(own.length)))
					.map(title),
			].join(", "),
		});
		full.push(...groups.flatMap((group) => group.paths));
	}
	const learn = englishPaths.filter((path) => path.startsWith("/learn/"));
	if (learn.length > 0) {
		await write(
			client,
			"learn/llms.txt",
			sectionIndex({
				title: title("/learn/") || "Learn",
				languages,
				groups: [
					{ label: undefined, entries: learn.map((path) => entry(path)) },
				],
			}),
		);
		sections.push({
			label: title("/learn/") || "Learn",
			path: "/learn/llms.txt",
			about: learn
				.filter((path) => path !== "/learn/")
				.map(title)
				.join(", "),
		});
		full.push(...learn);
	} else {
		// A self-hosted server sends the posts' readers to Bencher Cloud.
		sections.push({
			label: "Learn",
			path: `${site}/learn/llms.txt`,
			about: "",
		});
	}
	const home = englishPaths.includes("/docs/") ? ["/docs/"] : [];
	const everything = llmsFull({
		origin,
		block: agentBlock({ path: "/docs/", origin }),
		twins: [...home, ...full.filter((path) => path !== "/docs/")].map(
			(path) => markdowns.get(path) ?? "",
		),
	});
	await write(client, "llms-full.txt", everything);
	await write(
		client,
		"llms.txt",
		llmsIndex({
			origin,
			languages,
			fullBytes: Buffer.byteLength(everything),
			sections,
			discovery: [
				{
					label: "Search",
					path: "/.well-known/search?q=<QUERY>",
					about: "the best sections for a query, as Markdown, with their URLs",
				},
				...discovery,
			],
		}),
	);
};
