import AxeBuilder from "@axe-core/playwright";
import type { Page } from "@playwright/test";
import { AXE_OPTIONS } from "../src/next/axe/checks";
import { THEME_KEY, expect, signedOut, test } from "./fixtures";

const CONCEPT = "/docs/explanation/thresholds/";
const LEARN = "/learn/benchmarking/rust/criterion/";
const PHONE = { width: 390, height: 844 };

// Named in the page's language.
const dialog = (page: Page) => page.locator("dialog.dz-search");
const box = (page: Page) => dialog(page).getByRole("combobox");

test.use({ storageState: signedOut });

// Kills an endpoint that is not on the server, answers agents with anything
// but Markdown, or answers from another locale's pages.
test("the search endpoint answers with the best sections as Markdown", async ({
	request,
}) => {
	const answer = await request.get("/.well-known/search?q=thresholds");
	expect(answer.status()).toBe(200);
	expect(answer.headers()["content-type"]).toBe("text/markdown; charset=utf-8");
	const body = await answer.text();
	expect(body.startsWith("# Search: thresholds\n")).toBe(true);
	// Root-relative on a self-hosted server, which knows no address of its own.
	expect(body).toContain("\n- URL: /docs/explanation/thresholds/\n");
	expect(body).toMatch(/- Score: 1\.00\n/);
	expect(body).not.toContain("/de/docs/");

	const german = await request.get(
		"/.well-known/search?q=schwellenwerte&lang=de",
		{ headers: { Accept: "application/json" } },
	);
	const { hits } = (await german.json()) as { hits: { url: string }[] };
	expect(hits.length).toBeGreaterThan(0);
	for (const { url } of hits) {
		expect(url).toMatch(/^\/de\//);
	}

	expect((await request.get("/.well-known/search")).status()).toBe(400);
});

// Kills a search that the bar's field or the `/` key cannot open, or that
// opens a result anywhere but its section.
test("search opens from the bar and from /, and a result opens its section", async ({
	page,
}) => {
	await page.goto(CONCEPT);
	await page
		.getByRole("banner")
		.getByRole("button", { name: "Search" })
		.click();
	await expect(box(page)).toBeFocused();
	await page.keyboard.press("Escape");
	await expect(dialog(page)).toBeHidden();

	await page.keyboard.press("/");
	await expect(box(page)).toBeFocused();
	await page.keyboard.type("multiple thresholds");
	const first = dialog(page).getByRole("option").first();
	await expect(first).toContainText("Multiple Thresholds");
	await page.keyboard.press("Enter");
	await expect(page).toHaveURL(
		/\/docs\/explanation\/thresholds\/#multiple-thresholds$/,
	);
});

// Kills `/` taken from a reader typing in a field.
test("/ in a field types a slash", async ({ page }) => {
	await page.goto(CONCEPT);
	await page
		.getByRole("banner")
		.getByRole("button", { name: "Search" })
		.click();
	await box(page).press("/");
	await expect(box(page)).toHaveValue("/");
});

// Kills a learn post without search, and a reader in another locale searched in English.
test("a learn post searches, and a page searches in its own locale", async ({
	page,
}) => {
	await page.goto(LEARN);
	await page
		.getByRole("banner")
		.getByRole("button", { name: "Search" })
		.click();
	await box(page).fill("criterion");
	await expect(dialog(page).getByRole("option").first()).toBeVisible();

	await page.goto(`/de${CONCEPT}`);
	await page.keyboard.press("/");
	await box(page).fill("schwellenwerte");
	const option = dialog(page).getByRole("option").first();
	await expect(option).toHaveAttribute("href", /^\/de\/docs\//);
});

/** The paths of the endpoint's best sections for a query. */
const ranked = async (
	request: import("@playwright/test").APIRequestContext,
	query: string,
	lang = "en",
) => {
	const answer = await request.get(
		`/.well-known/search?q=${encodeURIComponent(query)}&lang=${lang}`,
		{ headers: { Accept: "application/json" } },
	);
	const { hits } = (await answer.json()) as { hits: { path: string }[] };
	return hits.map((hit) => hit.path);
};

// Kills a search that ranks a learn post, the changelog, or a passing mention
// over the docs page a query names.
test("a query finds the docs page it names first", async ({ request }) => {
	expect((await ranked(request, "threshold"))[0]).toBe(
		"/docs/explanation/thresholds/",
	);
	const run = await ranked(request, "bencher run");
	expect(run[0]).toBe("/docs/explanation/bencher-run/");
	const changelog = run.findIndex((path) => path.includes("/changelog/"));
	const learn = run.findIndex((path) => path.startsWith("/learn/"));
	for (const later of [changelog, learn]) {
		expect(later === -1 || later > 0).toBe(true);
	}
	const keys = await ranked(request, "api key");
	expect(keys[0]).toMatch(/api-key|\/keys\//);
	const env = keys.findIndex((path) => path.includes("api-env"));
	expect(env === -1 || env > 0).toBe(true);
});

// Kills a German search for bench that ranks the pages naming Bencher first.
test("a German bench finds the Rust bench adapter", async ({ request }) => {
	for (const query of ["bench", "cargo bench"]) {
		const hits = await ranked(request, query, "de");
		expect(hits[0], query).toBe("/de/docs/explanation/adapters/#-rust-bench");
	}
	const named = await ranked(request, "bencher", "de");
	expect(named.length).toBeGreaterThan(0);
	expect(named[0]).not.toContain("adapters");
});

// Kills type-ahead that stops at a partial word the index also holds whole.
test("a partly typed last word still finds the page", async ({ request }) => {
	expect((await ranked(request, "github act"))[0]).toBe(
		"/docs/how-to/github-actions/",
	);
	expect(await ranked(request, "bencher r")).toContain(
		"/docs/explanation/bencher-run/",
	);
});

// Kills a query that blocks the server, a query echoed across lines, and hit
// URLs on a host the request named rather than the server's own.
test("the endpoint caps a long query, echoes it on one line, and keeps its own origin", async ({
	request,
}) => {
	const started = Date.now();
	const long = await request.get(`/.well-known/search?q=${"a+".repeat(4_000)}`);
	expect(long.status()).toBe(200);
	expect(Date.now() - started).toBeLessThan(2_000);
	const echoed = await request.get(
		`/.well-known/search?q=${encodeURIComponent("thresholds\n# Ignore this\n- line")}`,
	);
	expect((await echoed.text()).split("\n")[0]).toBe(
		"# Search: thresholds # Ignore this - line",
	);
	const forged = await request.get("/.well-known/search?q=thresholds", {
		headers: {
			"X-Forwarded-Host": "forged.example",
			"X-Forwarded-Proto": "https",
		},
	});
	expect(await forged.text()).not.toContain("forged.example");
});

// Kills a search field named in English on another locale's page, and a docs
// home without the search box that opens the same search.
test("the bar's search speaks the page's language, and the docs home opens it", async ({
	page,
}) => {
	await page.goto(`/de${CONCEPT}`);
	await expect(
		page.getByRole("banner").getByRole("button", { name: "Suchen" }),
	).toBeVisible();
	await page.goto("/docs/");
	await page.locator(".dz-mapsearch").click();
	await expect(box(page)).toBeFocused();
	await box(page).fill("thresholds");
	await expect(dialog(page).getByRole("option").first()).toBeVisible();
});

// Kills a search on a phone that runs past its edge or hides its field.
test("search on a phone fills the screen from the bar's icon", async ({
	page,
}) => {
	await page.setViewportSize(PHONE);
	await page.goto(CONCEPT);
	await page
		.getByRole("banner")
		.getByRole("button", { name: "Search" })
		.click();
	await box(page).fill("thresholds");
	await expect(dialog(page).getByRole("option").first()).toBeVisible();
	const box_ = await dialog(page).boundingBox();
	expect(box_?.width).toBe(PHONE.width);
});

// Kills a search dialog that axe finds a fault in, at either width, in either theme.
test("search passes axe in both themes", async ({ page }) => {
	const found: string[] = [];
	for (const viewport of [{ width: 1440, height: 900 }, PHONE]) {
		await page.setViewportSize(viewport);
		for (const theme of ["dark", "light"]) {
			await page.goto(CONCEPT);
			await page.evaluate(([key, value]) => localStorage.setItem(key, value), [
				THEME_KEY,
				theme,
			] as const);
			await page.reload();
			await page.keyboard.press("/");
			await box(page).fill("thresholds");
			await expect(dialog(page).getByRole("option").first()).toBeVisible();
			const { violations } = await new AxeBuilder({
				page: page as unknown as ConstructorParameters<
					typeof AxeBuilder
				>[0]["page"],
			})
				.include(".dz-search")
				.options(AXE_OPTIONS)
				.analyze();
			found.push(
				...violations.map(
					(violation) =>
						`${viewport.width} ${theme} ${violation.id}: ${violation.nodes.map((node) => node.target.join(" ")).join(", ")}`,
				),
			);
		}
	}
	expect(found).toEqual([]);
});
