import { expect, signedOut, test } from "./fixtures";
import { observeLayoutShift } from "./speed";

const POST = "/learn/benchmarking/rust/criterion/";
const ENGINEERING = "/learn/engineering/sqlite-performance-tuning/";
const AUTHOR = "/author/everett-pompeii/";

test.use({ storageState: signedOut });

test.describe("a learn post", () => {
	test.use({ viewport: { width: 1440, height: 900 } });

	// Kills a post still drawn with Bulma, a post with the docs' tab row or a
	// sidebar, and a post that loses its author, its date, or its contents.
	test("reads in one column with its author, its date, and its contents", async ({
		page,
	}) => {
		await page.goto(POST);
		await expect(page.locator('link[href*="bulma"]')).toHaveCount(0);
		await expect(page.getByRole("navigation", { name: "Docs" })).toHaveCount(0);
		await expect(page.locator(".dz-rail")).toHaveCount(0);
		const byline = page.locator(".dz-byline");
		await expect(
			byline.getByRole("link", { name: /Everett Pompeii/ }),
		).toHaveAttribute("href", "/author/everett-pompeii/");
		await expect(byline.locator("time")).toHaveText("January 28, 2024");
		const toc = page
			.locator(".dz-side")
			.getByRole("navigation", { name: "On this page" });
		await expect(toc.getByRole("link").first()).toBeVisible();
		await expect(page.locator(".dz-end time")).toBeVisible();
		await expect(
			page.locator(".dz-end").getByRole("link", { name: "Edit on GitHub" }),
		).toHaveCount(0);
	});

	// Kills a byline that shows an author's initials in place of their picture, in
	// any locale, a picture of another host, and one that a screen reader names twice.
	test("shows its author's picture from the site itself", async ({ page }) => {
		for (const path of [POST, `/ja${ENGINEERING}`]) {
			await page.goto(path);
			const picture = page.locator(".dz-byline img");
			await expect(picture).toHaveAttribute(
				"src",
				/^\/assets\/everett-pompeii-64\.[\w-]+\.webp$/,
			);
			await expect(picture).toHaveAttribute("alt", "");
			await expect(picture).toHaveJSProperty("naturalWidth", 64);
			expect(await picture.boundingBox()).toMatchObject({
				width: 28,
				height: 28,
			});
		}
	});

	// Kills a post whose link preview names Bencher in place of its author, in any locale.
	test("names its author in its link preview", async ({ page }) => {
		for (const path of [POST, `/de${POST}`, `/ja${ENGINEERING}`]) {
			await page.goto(path);
			for (const [name, content] of [
				["article:author", "Everett Pompeii"],
				["article:section", "Technology"],
				["article:tag", "Continuous Benchmarking"],
				["twitter:creator", "@epompeii"],
			] as const) {
				await expect(
					page.locator(
						`meta:is([property="${name}"], [name="${name}"])[content="${content}"]`,
					),
					`${path} ${name}`,
				).toHaveCount(1);
			}
		}
	});

	// Kills a call to action that forgets the post's harness, or names one on a post with none.
	test("ends with a call to action for its harness, or for catching regressions", async ({
		page,
	}) => {
		await page.goto(POST);
		const cta = page.locator(".dz-cta");
		await expect(cta).toContainText("Track your Criterion benchmarks in CI");
		await expect(
			cta.getByRole("link", { name: "Start for free" }),
		).toHaveAttribute("href", "/auth/signup");
		await expect(
			cta.getByRole("link", { name: "Criterion docs" }),
		).toHaveAttribute("href", "/docs/harnesses/rust/criterion/");

		await page.goto(ENGINEERING);
		await expect(page.locator(".dz-cta")).toContainText(
			"Catch performance regressions before they merge",
		);
	});

	// Kills a translated post that draws its byline or its call to action in
	// English, or leaves out its date.
	test("speaks its locale", async ({ page }) => {
		await page.goto(`/de${POST}`);
		await expect(page.locator(".dz-byline time")).toHaveText("28. Januar 2024");
		await expect(page.locator(".dz-end time")).toBeVisible();
		await expect(page.locator(".dz-cta")).toContainText(
			"Verfolgen Sie Ihre Criterion-Benchmarks in CI",
		);
	});
});

// Kills an author page whose paragraphs run together, and one whose links to the
// author's profiles show nothing.
test("the author page spaces its paragraphs and shows its links", async ({
	page,
}) => {
	await page.goto(AUTHOR);
	const gaps = await page.locator("main article").evaluate((article) => {
		const boxes = [...article.querySelectorAll("p")].map((paragraph) =>
			paragraph.getBoundingClientRect(),
		);
		return boxes
			.slice(1)
			.map((box, index) => box.top - (boxes[index]?.bottom ?? 0));
	});
	expect(gaps.length).toBeGreaterThan(1);
	expect(Math.min(...gaps)).toBeGreaterThanOrEqual(12);
	for (const [name, href] of [
		["GitHub", "https://github.com/epompeii"],
		["LinkedIn", "https://www.linkedin.com/in/epompeii/"],
	] as const) {
		const link = page.locator("main").getByRole("link", { name, exact: true });
		await expect(link).toHaveAttribute("href", href);
		await expect(link).toBeVisible();
		await expect(link.locator("svg")).toBeVisible();
	}
});

// Kills a Copy as Markdown and a language menu on a page that has no twin and no
// translations, and the empty row or column that they would leave behind.
for (const [name, viewport] of [
	["desktop", { width: 1440, height: 900 }],
	["phone", { width: 390, height: 844 }],
] as const) {
	test.describe(`the author page on a ${name}`, () => {
		test.use({ viewport });

		test("shows no page actions", async ({ page }) => {
			await page.goto(AUTHOR);
			await expect(
				page.getByRole("heading", { level: 1, name: "Everett Pompeii" }),
			).toBeVisible();
			await expect(page.locator(".dz-acts, .dz-sub, .dz-side")).toHaveCount(0);
		});
	});
}

// Kills a picture with no height, which pushes the page down when it lands.
for (const [name, viewport] of [
	["desktop", { width: 1440, height: 900 }],
	["phone", { width: 390, height: 844 }],
] as const) {
	test.describe(`a slow picture on a ${name}`, () => {
		test.use({ viewport });

		for (const path of [AUTHOR, POST]) {
			test(`moves nothing on ${path}`, async ({ page }) => {
				await observeLayoutShift(page);
				let land = () => {};
				const landed = new Promise<void>((resolve) => {
					land = resolve;
				});
				await page.route(/everett-pompeii/, async (route) => {
					if (route.request().resourceType() === "image") {
						await landed;
					}
					await route.continue();
				});
				await page.goto(path, { waitUntil: "commit" });
				const picture = page.locator("main img").first();
				await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
				await expect(picture).toHaveJSProperty("complete", false);
				land();
				await expect(picture).toHaveJSProperty("complete", true);
				await expect(picture).not.toHaveJSProperty("naturalWidth", 0);
				await page.evaluate(
					() =>
						new Promise((resolve) =>
							requestAnimationFrame(() => requestAnimationFrame(resolve)),
						),
				);
				expect(await page.evaluate(() => window.__layoutShift)).toBe(0);
			});
		}
	});
}
