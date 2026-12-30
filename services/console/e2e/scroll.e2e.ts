import type { Page } from "@playwright/test";
import {
	consolePath,
	expect,
	restingScroll,
	seed,
	signedIn,
	tabRow,
	test,
} from "./fixtures";

const { project, change } = seed.profiles;

test.use({
	storageState: signedIn(seed.member),
	timezoneId: "UTC",
	// Playwright hides the scroll bars, and a reader drags one.
	launchOptions: { ignoreDefaultArgs: ["--hide-scrollbars"] },
});

const scrolled = (page: Page) => page.evaluate(() => window.scrollY);

/** A finger's swipe up the page. */
const swipe = async (page: Page) => {
	const client = await page.context().newCDPSession(page);
	const touch = (type: "touchStart" | "touchMove" | "touchEnd", y?: number) =>
		client.send("Input.dispatchTouchEvent", {
			type,
			touchPoints: y === undefined ? [] : [{ x: 640, y }],
		});
	await touch("touchStart", 260);
	for (const y of [220, 180, 140, 100]) {
		await touch("touchMove", y);
	}
	await touch("touchEnd");
};

/** A drag of the page's scroll bar, by its thumb at the top. */
const drag = async (page: Page) => {
	const x = await page.evaluate(
		() => (document.documentElement.clientWidth + window.innerWidth) / 2,
	);
	await page.mouse.move(x, 30);
	await page.mouse.down();
	await page.mouse.move(x, 80, { steps: 5 });
	await page.mouse.up();
};

// Kills a page that opens where the one before it was left, one that takes its
// time to the top, and one that takes back a scroll the reader makes meanwhile.
for (const [input, scroll] of [
	[
		"the wheel",
		async (page: Page) => {
			await page.mouse.move(640, 200);
			await page.mouse.wheel(0, 150);
		},
	],
	["a key", (page: Page) => page.keyboard.press("PageDown")],
	["a finger", swipe],
	["the scroll bar", drag],
] as const) {
	test(`the next page opens at its top at once, and a scroll by ${input} right after counts`, async ({
		page,
	}) => {
		await page.setViewportSize({ width: 1280, height: 300 });
		await page.goto(`${consolePath(project.slug, "reports")}/${change}`);
		await expect(
			page.getByRole("table", { name: /^Lines in report / }),
		).toBeVisible();
		// The page grows as its later lines load.
		await expect
			.poll(async () => {
				await page.evaluate(() =>
					window.scrollTo({ top: document.documentElement.scrollHeight }),
				);
				return restingScroll(page);
			})
			.toBeGreaterThan(1_000);

		// A scroll's event comes with the next frame.
		await page.evaluate(() => {
			const onScroll = () => {
				if (location.pathname.endsWith("/settings")) {
					document.documentElement.dataset.first = String(window.scrollY);
					removeEventListener("scroll", onScroll);
				}
			};
			addEventListener("scroll", onScroll);
		});
		// A click by the test would first scroll the page up to the tab.
		await tabRow(page)
			.getByRole("link", { name: "Settings" })
			.dispatchEvent("click");
		await expect(page).toHaveURL(/\/settings$/);
		await scroll(page);
		await expect(page.locator("html")).toHaveAttribute("data-first", "0");
		await expect.poll(() => scrolled(page)).toBeGreaterThan(50);
		expect(await restingScroll(page)).toBeGreaterThan(50);
	});
}

const question = (page: Page, id: string) => page.locator(`details#${id}`);

/** How far below the top of the screen a question is. */
const below = (page: Page, id: string) =>
	question(page, id).evaluate((element) => element.getBoundingClientRect().top);

for (const [screen, viewport] of [
	["a desktop", { width: 1280, height: 720 }],
	["a phone", { width: 390, height: 844 }],
] as const) {
	test.describe(`Pricing on ${screen}`, () => {
		test.use({ viewport });

		/** Opens a question, and from its answer the one below it. */
		const followLink = async (page: Page) => {
			await page.goto("/pricing#faq-public-projects");
			await expect(question(page, "faq-public-projects")).toHaveAttribute(
				"open",
				"",
			);
			await expect
				.poll(() => below(page, "faq-public-projects"))
				.toBeCloseTo(0, 0);
			await question(page, "faq-public-projects")
				.getByRole("link", { name: "daily rate limits" })
				.click();
			await expect(question(page, "faq-rate-limiting")).toHaveAttribute(
				"open",
				"",
			);
			await expect
				.poll(() => below(page, "faq-rate-limiting"))
				.toBeCloseTo(0, 0);
		};

		// Kills a page that shows its top until its scripts are in, one that stops
		// short of the question till then, and a reload that shows the question
		// first and only then the reader's place.
		test("a link and a reload show their place before the page's scripts are in", async ({
			page,
		}) => {
			const id = "faq-bare-metal-account";
			let release = () => {};
			let released = Promise.resolve();
			const hold = () => {
				released = new Promise((resolve) => {
					release = resolve;
				});
			};
			await page.route("**/*", async (route) => {
				if (route.request().resourceType() === "script") {
					await released;
				}
				await route.fallback();
			});
			/** The question's place while the scripts are held, and after. */
			const settlesAt = async (top: number) => {
				await expect.poll(() => below(page, id)).toBeCloseTo(top, 0);
				await restingScroll(page);
				expect(await below(page, id)).toBeCloseTo(top, 0);
				expect(await page.evaluate(() => document.readyState)).toBe(
					"interactive",
				);
				release();
				await page.waitForLoadState();
				await restingScroll(page);
				expect(await below(page, id)).toBeCloseTo(top, 0);
			};

			hold();
			await page.goto(`/pricing#${id}`, { waitUntil: "commit" });
			await settlesAt(0);
			await expect(question(page, id)).toHaveAttribute("open", "");

			await page.mouse.move(200, 300);
			await page.mouse.wheel(0, -150);
			await expect.poll(() => below(page, id)).toBeCloseTo(150, 0);
			hold();
			await page.reload({ waitUntil: "commit" });
			await settlesAt(150);
		});

		// Kills a link that leaves a question closed, since the address names it
		// already.
		test("a link opens the question that the reader closed", async ({
			page,
		}) => {
			await followLink(page);
			await question(page, "faq-rate-limiting").locator("summary").click();
			await expect(question(page, "faq-rate-limiting")).not.toHaveAttribute(
				"open",
				"",
			);
			await question(page, "faq-public-projects")
				.getByRole("link", { name: "daily rate limits" })
				.click();
			await expect(question(page, "faq-rate-limiting")).toHaveAttribute(
				"open",
				"",
			);
			await expect
				.poll(() => below(page, "faq-rate-limiting"))
				.toBeCloseTo(0, 0);
		});

		// Kills a link to a question that leaves it closed or off the screen, and a
		// reload that closes the question above it and so opens past it.
		test("a link to a question opens it at the top of the screen, and a reload keeps it there", async ({
			page,
		}) => {
			await followLink(page);
			await page.reload();
			await restingScroll(page);
			await expect(page).toHaveURL(/#faq-rate-limiting$/);
			await expect(question(page, "faq-rate-limiting")).toHaveAttribute(
				"open",
				"",
			);
			expect(await below(page, "faq-rate-limiting")).toBeCloseTo(0, 0);
		});

		// Kills a page that takes the reader back to the question its address names.
		test("a reload and Back open the questions where the reader left them", async ({
			page,
		}) => {
			await followLink(page);
			await question(page, "faq-public-projects").locator("summary").click();
			await expect(question(page, "faq-public-projects")).not.toHaveAttribute(
				"open",
				"",
			);
			await question(page, "faq-rate-limiting").evaluate((element) =>
				window.scrollBy({ top: element.getBoundingClientRect().top }),
			);
			await page.mouse.move(200, 300);
			await page.mouse.wheel(0, 150);
			await expect
				.poll(() => below(page, "faq-rate-limiting"))
				.toBeCloseTo(-150, 0);
			await restingScroll(page);
			await page.reload();
			await restingScroll(page);
			expect(await below(page, "faq-rate-limiting")).toBeCloseTo(-150, 0);

			await page.goto("/docs/");
			await page.goBack();
			await restingScroll(page);
			await expect(page).toHaveURL(/#faq-rate-limiting$/);
			expect(await below(page, "faq-rate-limiting")).toBeCloseTo(-150, 0);
		});

		// Kills a link to an open question that forgets which ones are open, and a
		// reload that names one of them in the address in place of the link's.
		test("a reload keeps every question open after a link to one that was open", async ({
			page,
		}) => {
			const asked = [
				"faq-public-projects",
				"faq-rate-limiting",
				"faq-bare-metal-account",
			];
			await page.goto(`/pricing#${asked[0]}`);
			for (const id of asked.slice(1)) {
				await question(page, id).locator("summary").click();
				await expect(page).toHaveURL(new RegExp(`#${id}$`));
			}
			await question(page, "faq-bare-metal-account")
				.getByRole("link", { name: "daily rate limits" })
				.click();
			await expect
				.poll(() => below(page, "faq-rate-limiting"))
				.toBeCloseTo(0, 0);
			await page.reload();
			await restingScroll(page);
			expect(await below(page, "faq-rate-limiting")).toBeCloseTo(0, 0);
			for (const id of asked) {
				await expect(question(page, id)).toHaveAttribute("open", "");
			}
			await expect(page).toHaveURL(/#faq-rate-limiting$/);
		});
	});
}

// Kills a link that leaves a question short of the top, since the page was too
// short for it while the question was closed.
test("a link to a question on Pricing opens it at the top of a tall screen", async ({
	page,
}) => {
	await page.goto("/pricing#faq-public-projects");
	const rest = await question(page, "faq-rate-limiting").evaluate(
		(element) =>
			document.documentElement.getBoundingClientRect().bottom -
			element.getBoundingClientRect().top,
	);
	await page.setViewportSize({ width: 1280, height: Math.round(rest) + 40 });
	await question(page, "faq-public-projects")
		.getByRole("link", { name: "daily rate limits" })
		.click();
	await expect(question(page, "faq-rate-limiting")).toHaveAttribute("open", "");
	await expect.poll(() => below(page, "faq-rate-limiting")).toBeCloseTo(0, 0);
});
