import { randomUUID } from "node:crypto";
import type { Page } from "@playwright/test";
import { continueWithEmail, pasteCode } from "./door";
import { expect, seed, signedIn, signedOut, test, RELAY } from "./fixtures";
import { answerPaidUsage } from "./paid";

const billingPath = (organization: string) =>
	`/console/organizations/${organization}/billing`;
const heading = (page: Page) =>
	page.getByRole("heading", { level: 1, name: "Billing" });
const keyBox = (page: Page) => page.locator('[aria-labelledby="sec-key"]');

test.use({ storageState: signedIn(seed.member) });

test.describe("Billing", () => {
	// Kills a licensed install drawn without its license in active series, or
	// with the key before the organization's UUID.
	test("a licensed organization shows its license, then its UUID and key", async ({
		page,
	}) => {
		await page.goto(billingPath(seed.organization.slug));

		await expect(
			page.getByRole("region", { name: "Enterprise License" }),
		).toContainText("Active series");
		await expect(keyBox(page).locator(".formrow").first()).toContainText(
			seed.organization.uuid,
		);
		await expect(
			page.getByRole("textbox", { name: "License key" }),
		).not.toHaveValue("");
		await expect(
			page.getByRole("button", { name: "Replace key" }),
		).toBeDisabled();
	});
});

test.describe("a paid plan", () => {
	// Kills usage alerts that stay a placeholder when their code does not load, or that take the
	// rest of Billing with them.
	test("says when its usage alerts do not load", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/Failed to load resource|UsageAlerts/);
		await page.route(`${RELAY}/v0/organizations/*/usage`, (route) =>
			answerPaidUsage(route),
		);
		await page.route("**/assets/UsageAlerts.*.js", (route) => route.abort());
		await page.goto(billingPath(seed.organization.slug));

		await expect(page.getByRole("alert")).toHaveText(
			"Usage alerts did not load",
		);
		await expect(page.locator(".hold-alerts")).toHaveCount(0);
		await expect(
			page.getByRole("region", { name: "Payment method" }),
		).toBeVisible();
	});
});

test.describe("from General", () => {
	// Kills a rail whose Billing leaves the app for a full page load.
	test("the rail opens Billing in the app", async ({ page }) => {
		await page.goto(
			`/console/organizations/${seed.organization.slug}/settings`,
		);
		await expect(page.getByRole("textbox", { name: "Name" })).toHaveValue(
			seed.organization.name,
		);
		await page.evaluate(() => {
			(window as unknown as { stayed: boolean }).stayed = true;
		});
		await page
			.getByRole("navigation", { name: "Organization settings", exact: true })
			.getByRole("link", { name: "Billing" })
			.click();

		await expect(page).toHaveURL(billingPath(seed.organization.slug));
		await expect(heading(page)).toBeVisible();
		expect(
			await page.evaluate(
				() => (window as unknown as { stayed?: boolean }).stayed,
			),
		).toBe(true);
	});
});

const checkoutReturn = (organization: string) =>
	`/console/organizations/${organization}/checkout?checkout=cs_test_e2e`;

/** Every plan Billing posts, answering each with `status`. */
const planRequests = async (page: Page, status?: number) => {
	const plans: unknown[] = [];
	await page.route(`${RELAY}/v0/organizations/*/plan`, async (route) => {
		if (route.request().method() !== "POST") {
			return route.fallback();
		}
		plans.push(route.request().postDataJSON());
		if (status === undefined) {
			return route.fallback();
		}
		const response = await route.fetch();
		const { "content-length": _, ...headers } = response.headers();
		await route.fulfill({ response, status, json: {}, headers });
	});
	return plans;
};

test.describe("a new account from Pricing", () => {
	test.use({ storageState: signedOut });

	const press = async (page: Page, name: string) => {
		await page.goto("/pricing");
		// The press works once the table's own script has drawn it.
		await page.waitForLoadState("networkidle");
		await page.getByRole("button", { name }).click();
	};
	const signUpFrom = async (page: Page, name: string) => {
		await press(page, name);
		const { code } = await continueWithEmail(
			page,
			`plan-${randomUUID().slice(0, 8)}@nowhere.example`,
		);
		await pasteCode(page, code);
	};

	// Kills a reader who chose Free sent to a page about payment.
	test("Free leads to the setup, and again once signed in", async ({
		page,
	}) => {
		await signUpFrom(page, "Sign up for Free");
		await expect(page).toHaveURL("/console/setup");
		await press(page, "Sign up for Free");
		await expect(page).toHaveURL("/console/setup");
	});

	// Kills Pro that starts no checkout, or one whose return leaves an account
	// with no project away from its setup.
	test("Pro leads to its checkout, and from there to the setup", async ({
		page,
	}) => {
		// As Bencher Cloud answers for an account on Free, which this suite's server has none of.
		await page.route(`${RELAY}/v0/organizations/*/usage`, async (route) => {
			const response = await route.fetch();
			const { "content-length": _, ...headers } = response.headers();
			const json = { ...(await response.json()), kind: "cloud_free" };
			await route.fulfill({ response, headers, json });
		});
		const checkouts: string[] = [];
		await page.route(`${RELAY}/v0/checkout`, (route) => {
			const { organization } = route.request().postDataJSON();
			checkouts.push(organization);
			return route.fulfill({
				json: {
					session: "cs_test_e2e",
					url: `${seed.console_url}${checkoutReturn(organization)}`,
				},
			});
		});
		const plans = await planRequests(page, 201);
		await signUpFrom(page, "Start 1-month free trial");
		await expect(page).toHaveURL("/console/setup");
		expect(checkouts).toHaveLength(1);
		expect(plans).toEqual([{ checkout: "cs_test_e2e" }]);
	});
});

test.describe("Stripe's return", () => {
	// Kills a classic checkout return that reaches Billing without Stripe's
	// query, or through a page of its own.
	test("the classic checkout redirects to Billing with Stripe's query", async ({
		request,
	}) => {
		const response = await request.get(checkoutReturn(seed.organization.slug), {
			maxRedirects: 0,
		});
		expect(response.status()).toBe(301);
		const location = new URL(
			response.headers().location ?? "",
			seed.console_url,
		);
		expect(`${location.pathname}${location.search}`).toBe(
			`${billingPath(seed.organization.slug)}?checkout=cs_test_e2e`,
		);
	});

	// Kills a return that reaches the new Billing without its plan recorded,
	// records it twice, keeps the session on the link for a reload to record
	// again, or says Enrolled over the usage from before the plan.
	test("records the plan once and says so with the usage read after it", async ({
		page,
	}) => {
		const plans = await planRequests(page, 201);
		// A usage read from before the plan never answers, and every one after it waits for the test.
		const held: (() => void)[] = [];
		let reads = 0;
		await page.route(`${RELAY}/v0/organizations/*/usage`, async (route) => {
			reads += 1;
			if (plans.length === 0) {
				await new Promise<void>(() => {});
			}
			await new Promise<void>((resolve) => held.push(resolve));
			await route.fallback();
		});
		const enrolled = page.getByRole("status").filter({ hasText: "Enrolled" });
		const license = page.getByRole("region", { name: "Enterprise License" });
		await page.goto(checkoutReturn(seed.organization.slug));

		await expect(page).toHaveURL(billingPath(seed.organization.slug));
		await expect.poll(() => held.length).toBeGreaterThan(0);
		await page.waitForTimeout(200);
		await expect(enrolled).toHaveCount(0);
		await expect(license).toHaveCount(0);

		for (const release of held) {
			release();
		}
		await expect(enrolled).toHaveText("Enrolled in Pro");
		await expect(license).toBeVisible();
		await page.waitForLoadState("networkidle");
		expect(plans).toEqual([{ checkout: "cs_test_e2e" }]);
		expect(reads).toBe(1);
	});

	// Kills a failed return that says nothing.
	test("says why the plan was not recorded", async ({ allowErrors, page }) => {
		allowErrors(/^404 POST \/api\/v0\/organizations\/pompeii-llc\/plan$/);
		const plans = await planRequests(page);
		await page.goto(checkoutReturn(seed.organization.slug));

		await expect(page).toHaveURL(billingPath(seed.organization.slug));
		await expect(
			page.getByRole("alert").filter({ hasText: "Pro plan" }),
		).toHaveText(/^Bencher did not record the Pro plan/);
		expect(plans).toHaveLength(1);
	});
});
