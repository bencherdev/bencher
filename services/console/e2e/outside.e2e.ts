import { expect, seed, settle, signedIn, test } from "./fixtures";
import { unchecked } from "./outside";

/** A page that draws one of Font Awesome's icons. */
const HELP = `/console/users/${seed.member.user.slug}/help`;
const ICONS = /^https:\/\/(use\.fontawesome\.com|cdn\.jsdelivr\.net)\//;

test.use({ storageState: signedIn(seed.member) });

test.describe("the icons of a classic page", () => {
	// Kills a hash of another file, a file that the browser may not read to
	// hash it, and a page without either file.
	test("draw from files that the browser checked", async ({ page }) => {
		// Only the real files show that the hashes fit them.
		await page.route(ICONS, (route) => route.continue());
		await page.goto(HELP);
		await expect(page.locator("svg.fa-chevron-left")).toBeVisible();

		// No page has an icon of this one, so the test draws it.
		const devicon = page.locator(".devicon-rust-original");
		await page
			.locator("main")
			.evaluate((main) =>
				main.insertAdjacentHTML(
					"afterbegin",
					'<i class="devicon-rust-original"></i>',
				),
			);
		await expect(devicon).toHaveCSS("font-family", "devicon");
		await expect
			.poll(() => page.evaluate(() => document.fonts.check("16px devicon")))
			.toBe(true);
	});

	// Kills a page that takes whatever another origin serves.
	test("do not draw from a file that changed", async ({
		page,
		allowErrors,
	}) => {
		allowErrors(/Failed to find a valid digest in the 'integrity' attribute/);
		const served: string[] = [];
		await page.route(ICONS, async (route) => {
			const type = route.request().resourceType();
			served.push(type);
			await route.fulfill({
				headers: { "access-control-allow-origin": "*" },
				...(type === "script"
					? {
							contentType: "text/javascript",
							body: 'document.documentElement.dataset.ran = "";',
						}
					: {
							contentType: "text/css",
							body: ":root { --applied: 1; }",
						}),
			});
		});
		await page.goto(HELP);
		await expect(page.locator("i.fa-chevron-left")).toBeAttached();
		await settle(page);
		expect(served).toEqual(expect.arrayContaining(["script", "stylesheet"]));
		const root = page.locator(":root");
		await expect(root).not.toHaveAttribute("data-ran");
		expect(
			await root.evaluate((html) =>
				getComputedStyle(html).getPropertyValue("--applied"),
			),
		).toBe("");
	});
});

// Kills a page that loads a script or a stylesheet of another origin with no hash.
// The built pages have a check of their own, in `built/outside.built.ts`.
test("a page that the server renders names the hash of each file of another origin", async ({
	page,
}) => {
	const { slug } = seed.projects.hashbrown;
	for (const path of [
		HELP,
		"/auth/login",
		"/console",
		"/console/onboard/key",
		"/explore/",
		`/console/projects/${slug}/`,
		`/perf/${slug}`,
		`/perf/${slug}/embed`,
	]) {
		const response = await page.request.get(path);
		expect.soft(response.status(), path).toBe(200);
		expect.soft(unchecked(await response.text()), path).toEqual([]);
	}
});
