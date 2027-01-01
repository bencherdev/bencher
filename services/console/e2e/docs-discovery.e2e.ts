import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readdirSync, readFileSync } from "node:fs";
import { expect, test } from "./fixtures";

// A link in a discovery file, as a path on this server: a Bencher Cloud
// build names bencher.dev, and a self-hosted build is root-relative.
const local = (link: string) => {
	const url = new URL(link, "http://x");
	return `${url.pathname}${url.search}`;
};

// Kills a skills index that another client cannot read, a skill whose archive
// is not served as one or does not match its digest, and an archive that `tar`
// cannot unpack or that lacks a file the skill links.
test("the skills index lists each skill, and each skill's archive holds its files", async ({
	request,
}) => {
	const indexes = await Promise.all(
		[
			"/.well-known/agent-skills/index.json",
			"/.well-known/skills/index.json",
		].map(async (path) => {
			const response = await request.get(path);
			expect(response.status(), path).toBe(200);
			return response.json();
		}),
	);
	expect(indexes[1]).toEqual(indexes[0]);
	const [index] = indexes;
	expect(index.$schema).toBe(
		"https://schemas.agentskills.io/discovery/0.2.0/schema.json",
	);
	expect(index.skills.map((skill: { name: string }) => skill.name)).toEqual([
		"bencher",
	]);
	for (const skill of index.skills) {
		expect(skill.type).toBe("archive");
		expect(skill.description.length).toBeGreaterThan(20);
		expect(skill.description.length).toBeLessThanOrEqual(1024);
		const response = await request.get(local(skill.url));
		expect(response.status()).toBe(200);
		expect(response.headers()["content-type"]).toBe("application/gzip");
		const input = await response.body();
		expect(skill.digest).toBe(
			`sha256:${createHash("sha256").update(input).digest("hex")}`,
		);
		const tar = (...args: string[]) =>
			execFileSync("tar", args, { input, encoding: "utf8" });
		const files = tar("-tzf", "-").trim().split("\n");
		const body = tar("-xzOf", "-", "SKILL.md");
		expect(body).toContain(`\nname: ${skill.name}\n`);
		const linked = [
			...body.matchAll(/\]\(\.\/([a-z-]+\.md)(?:#[^)]*)?\)/g),
		].map(([, file]) => file ?? "");
		expect(linked.length).toBeGreaterThan(0);
		expect(files).toEqual(expect.arrayContaining(linked));
	}
});

// Kills a skill's file that an agent cannot read at an address of its own, the
// steps of a setup served as anything but Markdown, which the MCP server then
// takes for a console with no setup, and a canonical link to a page that is not there.
test("each file of the skill is served beside the others, and llms.txt names the setup's steps", async ({
	request,
}) => {
	const dir = new URL(
		"../../../plugins/bencher/skills/bencher/",
		import.meta.url,
	);
	const files = readdirSync(dir);
	expect(files.filter((file) => file.startsWith("setup")).sort()).toEqual([
		"setup-ci-runner.md",
		"setup-fork.md",
		"setup-gitlab.md",
		"setup-other-ci.md",
		"setup.md",
	]);
	for (const file of files) {
		const response = await request.get(
			`/.well-known/agent-skills/bencher/${file}`,
		);
		expect(response.status(), file).toBe(200);
		expect(await response.text(), file).toBe(
			readFileSync(new URL(file, dir), "utf8"),
		);
		const { "content-type": type, link } = response.headers();
		expect(type, file).toMatch(/^text\/markdown\b/);
		expect(link, file).toBeUndefined();
	}
	const index = await (await request.get("/llms.txt")).text();
	expect(index).toMatch(
		/^- \[Set up a repository\]\(\S*\/\.well-known\/agent-skills\/bencher\/setup\.md\): each step, for an agent with a shell$/m,
	);
});

// Kills an API catalog that is not an RFC 9727 linkset, or whose OpenAPI
// description is not served.
test("the API catalog links the API to its OpenAPI description", async ({
	request,
}) => {
	const response = await request.get("/.well-known/api-catalog");
	expect(response.status()).toBe(200);
	expect(response.headers()["content-type"]).toBe(
		'application/linkset+json; profile="https://www.rfc-editor.org/info/rfc9727"',
	);
	expect(response.headers().link).toBe(
		'</.well-known/api-catalog>; rel="api-catalog"',
	);
	const { linkset } = await response.json();
	const [catalog, api] = linkset;
	expect(catalog.item).toEqual([{ href: api.anchor }]);
	const [description] = api["service-desc"];
	const openapi = await request.get(local(description.href));
	expect(openapi.status()).toBe(200);
	expect((await openapi.json()).openapi).toMatch(/^3\./);
	expect((await request.get(local(api["service-doc"][0].href))).status()).toBe(
		200,
	);
	const head = await request.head("/.well-known/api-catalog");
	expect(head.headers().link).toBe(
		'</.well-known/api-catalog>; rel="api-catalog"',
	);
});

// Kills an AI Catalog with no MCP server card in it, and a card that points
// anywhere but the MCP server.
test("the AI Catalog holds the Bencher MCP server's card", async ({
	request,
}) => {
	const response = await request.get("/.well-known/ai-catalog.json");
	expect(response.status()).toBe(200);
	const catalog = await response.json();
	expect(catalog.specVersion).toBe("0.9");
	expect(catalog.entries.map(({ type }: { type: string }) => type)).toEqual([
		"application/mcp-server-card+json",
	]);
	const [{ data: card }] = catalog.entries;
	expect(card.$schema).toBe(
		"https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json",
	);
	expect(card.remotes).toEqual([
		{ type: "streamable-http", url: "https://mcp.bencher.dev/mcp" },
	]);
});

// Kills a feed that does not parse, an unreleased version in it, a release
// with no date of its own, an entry whose link leads to no section of the
// changelog, or not to the one that published posts link, and a changelog
// page, in any locale, that a feed reader cannot find the feed from.
test("the changelog's Atom feed parses and links each release", async ({
	page,
	request,
}) => {
	const response = await request.get("/changelog.atom");
	expect(response.status()).toBe(200);
	expect(response.headers()["content-type"]).toMatch(/^application\/atom\+xml/);
	const xml = await response.text();
	await page.goto("/docs/");
	const parsed = await page.evaluate((text) => {
		const doc = new DOMParser().parseFromString(text, "application/xml");
		return {
			error: doc.querySelector("parsererror")?.textContent ?? null,
			titles: [...doc.querySelectorAll("entry > title")].map(
				(title) => title.textContent,
			),
			links: [...doc.querySelectorAll("entry > link")].map((link) =>
				link.getAttribute("href"),
			),
			dates: [...doc.querySelectorAll("entry > updated")].map(
				(updated) => updated.textContent,
			),
		};
	}, xml);
	expect(parsed.error).toBeNull();
	expect(parsed.titles.length).toBeGreaterThan(50);
	expect(parsed.titles.some((title) => title?.startsWith("Pending"))).toBe(
		false,
	);
	// Newest first, each at the day its version was tagged.
	expect(parsed.dates.every((date) => date?.endsWith("T00:00:00Z"))).toBe(true);
	expect(parsed.dates).toEqual([...parsed.dates].sort().reverse());
	expect(parsed.dates[parsed.titles.indexOf("v0.6.21")]).toBe(
		"2026-12-18T00:00:00Z",
	);
	const [first = ""] = parsed.links;
	const changelog = await (await request.get(local(first ?? ""))).text();
	for (const path of ["/docs/", "/ja/docs/"]) {
		const html = await (
			await request.get(`${path}reference/changelog/`)
		).text();
		expect(html, path).toMatch(
			/<link rel="alternate" type="application\/atom\+xml"[^>]* href="\/changelog\.atom"/,
		);
	}
	const anchors = parsed.links.map((link) => new URL(link ?? "").hash);
	expect(anchors).toContain("#v045");
	expect(
		anchors.filter((anchor) => !changelog.includes(`id="${anchor.slice(1)}"`)),
	).toEqual([]);
});

// Kills a robots.txt that drops the docs' content signal, signals the whole
// site, or drops the Console's rules.
test("robots.txt sends the docs' content signal and keeps the Console's rules", async ({
	request,
}) => {
	const robots = await (await request.get("/robots.txt")).text();
	expect(robots).toContain(
		"\nContent-Signal: /docs/ ai-train=yes, search=yes, ai-input=yes\n",
	);
	expect(robots).not.toMatch(/^Content-Signal: (?!\/)/m);
	expect(robots).toContain("\nDisallow: /console/\n");
});
