// The docs' discovery files beside the twins: the skills index and archive,
// the AI Catalog with the MCP server card, the changelog's Atom feed, and the
// content signals. Plain JavaScript, since the build's integration loads it
// before anything compiles.
import { createHash } from "node:crypto";
import { gzipSync } from "node:zlib";

/** What the docs, the API reference, and the learn posts allow of agents. */
export const CONTENT_SIGNAL = "ai-train=yes, search=yes, ai-input=yes";

/** The Agent Skills discovery index's format, version 0.2.0. */
export const SKILLS_SCHEMA =
	"https://schemas.agentskills.io/discovery/0.2.0/schema.json";

/** The MCP server card's format (SEP-2127). */
export const MCP_CARD_SCHEMA =
	"https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json";

/** The AI Catalog, which holds the MCP server card. */
export const AI_CATALOG = "/.well-known/ai-catalog.json";

/**
 * A skill's name and description, from its `SKILL.md` frontmatter: a plain
 * or quoted value, or a folded block (`>`) of indented lines.
 *
 * @param {string} markdown
 * @returns {{ name: string, description: string }}
 */
export const skillFrontmatter = (markdown) => {
	const [, front = ""] = /^---\n([\s\S]*?)\n---\n/.exec(markdown) ?? [];
	const lines = front.split("\n");
	const value = (/** @type {string} */ key) => {
		const at = lines.findIndex((line) => line.startsWith(`${key}:`));
		if (at === -1) {
			return "";
		}
		const inline = (lines[at] ?? "").slice(key.length + 1).trim();
		if (inline !== ">" && inline !== ">-") {
			return inline.replace(/^"(.*)"$/, "$1");
		}
		const folded = [];
		for (const line of lines.slice(at + 1)) {
			if (!/^\s+\S/.test(line)) {
				break;
			}
			folded.push(line.trim());
		}
		return folded.join(" ");
	};
	return { name: value("name"), description: value("description") };
};

/** A tar header field, as octal digits that fill it but its last byte. @param {number} value @param {number} width */
const octal = (value, width) =>
	`${value.toString(8).padStart(width - 1, "0")}\0`;

/**
 * A skill as a gzipped tar: its files at the archive's root, in name order,
 * with no owner and no time, stored and not compressed, since each version of
 * zlib compresses in its own way. So the same Node version makes the same
 * archive, and the same digest, of the same files.
 *
 * @param {readonly { name: string, data: Buffer }[]} files
 */
export const skillArchive = (files) => {
	const blocks = [...files]
		.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
		.flatMap(({ name, data }) => {
			const header = Buffer.alloc(512);
			header.write(name, 0, 100);
			header.write(octal(0o644, 8), 100);
			header.write(octal(0, 8), 108);
			header.write(octal(0, 8), 116);
			header.write(octal(data.length, 12), 124);
			header.write(octal(0, 12), 136);
			header.write("        ", 148);
			header.write("0", 156);
			header.write("ustar\0", 257);
			header.write("00", 263);
			const sum = header.reduce((total, byte) => total + byte, 0);
			header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148);
			const padding = Buffer.alloc((512 - (data.length % 512)) % 512);
			return [header, data, padding];
		});
	const archive = gzipSync(Buffer.concat([...blocks, Buffer.alloc(1024)]), {
		level: 0,
	});
	// The gzip header names the system that wrote it; 255 is unknown.
	archive[9] = 255;
	return archive;
};

/**
 * The Agent Skills discovery index: each skill's name, description, the URL
 * of its archive, and the archive's digest.
 *
 * @param {readonly { name: string, description: string, url: string, archive: Buffer }[]} skills
 */
export const skillsIndex = (skills) => ({
	$schema: SKILLS_SCHEMA,
	skills: skills.map((skill) => ({
		name: skill.name,
		type: "archive",
		description: skill.description,
		url: skill.url,
		digest: `sha256:${createHash("sha256").update(skill.archive).digest("hex")}`,
	})),
});

/**
 * The server card of Bencher Cloud's MCP server, at the `mcp.` host of the
 * site, or of the deploy, such as `dev.mcp.` for the dev deploy.
 *
 * @param {{ version: string, site: string, env?: string | undefined }} options
 */
export const mcpCard = ({ version, site, env }) => {
	const url = new URL(site);
	const mcp = new URL(
		"/mcp",
		`${url.protocol}//${env ? `${env}.` : ""}mcp.${url.hostname}`,
	);
	return {
		$schema: MCP_CARD_SCHEMA,
		name: `${url.hostname.split(".").reverse().join(".")}/bencher`,
		title: "Bencher",
		description:
			"Query benchmark results, explain alerts, and submit benchmark runs to Bencher.",
		version,
		websiteUrl: `${url.origin}/docs/`,
		remotes: [{ type: "streamable-http", url: mcp.href }],
	};
};

/**
 * The AI Catalog (`/.well-known/ai-catalog.json`), with the MCP server card
 * inline.
 *
 * @param {{ card: ReturnType<typeof mcpCard>, site: string }} options
 */
export const aiCatalog = ({ card, site }) => ({
	specVersion: "0.9",
	entries: [
		{
			identifier: `urn:air:${new URL(site).hostname}:bencher:mcp`,
			type: "application/mcp-server-card+json",
			data: card,
		},
	],
});

/** @param {string} value */
const xml = (value) =>
	value
		.replace(/&/g, "&amp;")
		.replace(/</g, "&lt;")
		.replace(/>/g, "&gt;")
		.replace(/"/g, "&quot;");

/**
 * A changelog section's Markdown as HTML: its list, with inline code,
 * strong text, and links made absolute.
 *
 * @param {string} markdown
 * @param {string} site
 */
const sectionHtml = (markdown, site) => {
	const inline = (/** @type {string} */ text) =>
		xml(text)
			.replace(/`([^`]+)`/g, "<code>$1</code>")
			.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>")
			.replace(
				/\[([^\]]+)\]\(([^)\s]+)\)/g,
				(_, label, href) =>
					`<a href="${new URL(href.replace(/&amp;/g, "&"), site).href.replace(/&/g, "&amp;")}">${label}</a>`,
			);
	const items = markdown
		.split("\n")
		.map((line) => line.trim())
		.filter((line) => line.startsWith("- "))
		.map((line) => `<li>${inline(line.slice(2))}</li>`);
	return `<ul>${items.join("")}</ul>`;
};

/**
 * The changelog as an Atom feed: each released version, newest first, from
 * the changelog page's sections, dated by its heading, or by the page's last
 * modified date where its heading has none. A release does not change the
 * page's date, so the feed's own is the later of it and the newest release's.
 *
 * @param {{
 *   sections: readonly { u: string, h?: string, m: string }[],
 *   site: string,
 *   feed: string,
 *   updated: string,
 * }} options
 */
export const changelogFeed = ({ sections, site, feed, updated }) => {
	const releases = sections.filter(
		(section) =>
			section.h &&
			section.m.startsWith("## ") &&
			!section.h.startsWith("Pending"),
	);
	const page = new URL(sections[0]?.u ?? "/", site).href;
	const entries = releases.map((release) => {
		const [, title = "", date] =
			/^(.*?)(?:\s*\((\d{4}-\d{2}-\d{2})\))?$/.exec(release.h ?? "") ?? [];
		return {
			title,
			url: new URL(release.u, site).href,
			updated: date ? `${date}T00:00:00Z` : updated,
			html: sectionHtml(release.m, site),
		};
	});
	const [latest = updated] = [
		updated,
		...entries.map((entry) => entry.updated),
	].sort((a, b) => Date.parse(b) - Date.parse(a));
	return [
		'<?xml version="1.0" encoding="utf-8"?>',
		'<feed xmlns="http://www.w3.org/2005/Atom">',
		"<title>Bencher Changelog</title>",
		`<id>${xml(feed)}</id>`,
		`<link rel="self" href="${xml(feed)}"/>`,
		`<link href="${xml(page)}"/>`,
		`<updated>${xml(latest)}</updated>`,
		"<author><name>Bencher</name></author>",
		...entries.map((entry) =>
			[
				"<entry>",
				`<title>${xml(entry.title)}</title>`,
				`<id>${xml(entry.url)}</id>`,
				`<link href="${xml(entry.url)}"/>`,
				`<updated>${xml(entry.updated)}</updated>`,
				`<content type="html">${xml(entry.html)}</content>`,
				"</entry>",
			].join("\n"),
		),
		"</feed>",
		"",
	].join("\n");
};

/**
 * A `_headers` file with the docs' rules added to the rules it already holds,
 * such as the adapter's for the hashed assets, which the adapter may write
 * before or after this build step.
 *
 * @param {string} existing
 * @param {string} site
 */
export const withHeaders = (existing, site) =>
	existing.trim()
		? `${existing.trimEnd()}\n\n${headersFile(site)}`
		: headersFile(site);

/**
 * The docs' rules for Bencher Cloud's static assets (`_headers`): the content
 * signals on the docs, the API reference, and the learn posts, in every
 * locale, and their indexes, each twin's canonical link, and the media types of
 * the AI Catalog and of the skills' files, which no page stands for. The Console, the perf pages, and sign-in send no signal.
 *
 * Cloudflare runs the rules in the byte order of their paths, so a twin at
 * `<page>/index.md` drops the link that `/*.md` gave it, then sets its own.
 *
 * @param {string} site The site a canonical link names, as each page's own does.
 */
export const headersFile = (site) => {
	const canonical = `  Link: <${site}/:splat/>; rel="canonical"`;
	return `${[
		"/docs/*",
		"/learn/*",
		"/:lang/docs/*",
		"/:lang/learn/*",
		"/llms.txt",
		"/llms-full.txt",
	]
		.map((path) => `${path}\n  Content-Signal: ${CONTENT_SIGNAL}`)
		.concat(
			`/*.md\n${canonical}`,
			`/*/index.md\n  ! Link\n${canonical}`,
			"/.well-known/agent-skills/*.md\n  ! Link\n  Content-Type: text/markdown; charset=utf-8",
			`${AI_CATALOG}\n  Content-Type: application/ai-catalog+json`,
		)
		.join("\n\n")}\n`;
};
