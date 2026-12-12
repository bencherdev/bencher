import type { APIRequestContext, Page } from "@playwright/test";
import type { JsonConsoleAlerts } from "../src/types/bencher";
import { expect, seed, settle } from "./fixtures";

/** The name each row of the alerts made by `createManyAlerts` reads, in order. */
export const manyAlertNames = (count: number) =>
	Array.from(
		{ length: count },
		(_, index) => `bench-${String(index).padStart(2, "0")}`,
	);

/**
 * Open `path`, hold the next batch of its alerts at the route, dismiss the
 * first alert, and let that batch go once the API took the dismissal: the API
 * reads the batch from an offset the dismissal moved. Resolves to the offset
 * of every batch asked for.
 */
export const dismissWhileNextBatchIsOut = async (
	page: Page,
	path: string,
	label: string,
) => {
	const table = page.getByRole("table", { name: label, exact: true });
	const toTable = () =>
		page.evaluate((name) => {
			document
				.querySelector(`table[aria-label="${name}"]`)
				?.scrollIntoView({ block: "start", behavior: "instant" });
		}, label);
	let release = () => {};
	const held = new Promise<void>((resolve) => {
		release = resolve;
	});
	const offsets: number[] = [];
	await page.route(
		(url) => /\/v0\/console\/projects\/[^/]+\/alerts$/.test(url.pathname),
		async (route) => {
			if (route.request().method() === "GET") {
				const offset = Number(
					new URL(route.request().url()).searchParams.get("offset"),
				);
				offsets.push(offset);
				if (offset > 0) {
					await held;
				}
			}
			await route.continue();
		},
	);
	await page.goto(path);
	await expect(table).toBeVisible();
	await toTable();
	const first = table.getByRole("button", {
		name: "Dismiss the alert on bench-00",
	});
	await expect(first).toBeVisible();
	await expect(async () => {
		if (offsets.length < 2) {
			await page.mouse.wheel(0, 2_000);
		}
		expect(offsets.length).toBeGreaterThan(1);
	}).toPass();
	await toTable();
	const taken = page.waitForResponse(
		(response) =>
			response.request().method() === "PATCH" &&
			/\/v0\/console\/projects\/[^/]+\/alerts$/.test(response.url()),
	);
	await first.click();
	expect((await taken).ok()).toBe(true);
	release();
	return offsets;
};

/**
 * Open `path`, dismiss the first three alerts, and load three batches; return
 * to the window; then have another reader dismiss bench-03 and dismiss it here
 * too, which the API takes as no change, so the page reads the list again.
 * That reread's first batch is held until nothing else was asked for.
 * Resolves to the batch size, the offsets asked for on returning to the
 * window, and those asked for since the reread, in order.
 */
export const refocusThenReread = async (
	page: Page,
	request: APIRequestContext,
	slug: string,
	path: string,
	label: string,
) => {
	const table = page.getByRole("table", { name: label, exact: true });
	const toTable = () =>
		page.evaluate((name) => {
			document
				.querySelector(`table[aria-label="${name}"]`)
				?.scrollIntoView({ block: "start", behavior: "instant" });
		}, label);
	const dismiss = (name: string) =>
		table.getByRole("button", { name: `Dismiss the alert on ${name}` });
	const patched = () =>
		page.waitForResponse(
			(response) =>
				response.request().method() === "PATCH" &&
				/\/v0\/console\/projects\/[^/]+\/alerts$/.test(response.url()),
		);
	const offsets: number[] = [];
	let size = 0;
	const alerts = new Map<string, string>();
	let holding = false;
	let release = () => {};
	const held = new Promise<void>((resolve) => {
		release = resolve;
	});
	await page.route(
		(url) => /\/v0\/console\/projects\/[^/]+\/alerts$/.test(url.pathname),
		async (route) => {
			if (route.request().method() !== "GET") {
				await route.continue();
				return;
			}
			const params = new URL(route.request().url()).searchParams;
			const offset = Number(params.get("offset"));
			offsets.push(offset);
			size = Number(params.get("per_page"));
			if (holding && offset === 0) {
				await held;
			}
			const response = await route.fetch();
			const list = (await response.json()) as JsonConsoleAlerts;
			for (const group of list.groups) {
				for (const { line } of group.alerts) {
					const name = list.benchmarks[line.benchmark]?.name;
					if (name && line.alert) {
						alerts.set(name, line.alert.uuid);
					}
				}
			}
			await route.fulfill({ response });
		},
	);
	await page.goto(path);
	await expect(table).toBeVisible();
	await toTable();
	for (const name of manyAlertNames(3)) {
		const taken = patched();
		await dismiss(name).click();
		expect((await taken).ok()).toBe(true);
	}
	await expect(async () => {
		if (offsets.length < 3) {
			await page.mouse.wheel(0, 2_000);
		}
		expect(offsets.length).toBeGreaterThan(2);
	}).toPass();
	await settle(page);

	const returned = offsets.length;
	await page.evaluate(() =>
		window.dispatchEvent(new Event("visibilitychange")),
	);
	await expect.poll(() => offsets.length).toBeGreaterThan(returned);
	await settle(page);
	const focus = offsets.slice(returned);

	const elsewhere = await request.fetch(
		`${seed.api_url}/v0/console/projects/${slug}/alerts`,
		{
			method: "PATCH",
			headers: { Authorization: `Bearer ${seed.member.key}` },
			data: { status: "dismissed", alerts: [alerts.get("bench-03")] },
		},
	);
	expect(elsewhere.ok()).toBe(true);
	holding = true;
	const asked = offsets.length;
	await toTable();
	const taken = patched();
	await dismiss("bench-03").click();
	expect((await taken).ok()).toBe(true);
	await expect(page.getByText("Some alerts did not change")).toBeVisible();
	await expect.poll(() => offsets.length).toBeGreaterThan(asked);
	// Nothing else is asked for while the first batch is out.
	await page.waitForTimeout(500);
	expect.soft(offsets.slice(asked)).toEqual([0]);
	holding = false;
	release();
	await expect.poll(() => offsets.length).toBeGreaterThan(asked + 1);
	await settle(page);
	return { size, focus, reread: () => offsets.slice(asked) };
};

/**
 * Each alert row's name in the table labelled `label`, top to bottom, once
 * every batch has loaded. The page scrolls by the wheel and is read as it
 * stands, never by waiting on an animation frame inside the page: on a busy
 * machine headless Chromium can stop drawing a page that no input reaches, and
 * a frame awaited there never comes, so the evaluate outlives the test.
 */
export const alertsTopToBottom = async (
	page: Page,
	label: string,
	last: string,
) => {
	// Over the table, since a wheel over a plot zooms it instead.
	const wheel = async (
		{ over }: { over: { x: number; y: number } | undefined },
		by: number,
	) => {
		if (over) {
			await page.mouse.move(over.x, over.y);
		}
		await page.mouse.wheel(0, by);
	};
	await expect(async () => {
		await wheel(await drawnRows(page, label), 5_000);
		expect((await drawnRows(page, label)).names.at(-1)?.[1]).toBe(last);
	}).toPass();
	await settle(page);

	const names = new Map<number, string>();
	let nudge = 0;
	await page.evaluate((name) => {
		[...document.querySelectorAll("table")]
			.find((each) => each.getAttribute("aria-label") === name)
			?.scrollIntoView({ block: "start", behavior: "instant" });
	}, label);
	await expect(async () => {
		const drawn = await drawnRows(page, label);
		// Rows drawn for where the page last stood until the table catches up.
		if (drawn.caughtUp) {
			for (const [index, name] of drawn.names) {
				names.set(index, name);
			}
			if (!drawn.end) {
				await wheel(drawn, drawn.half);
			}
		} else {
			// The table may be waiting on a frame, which no input here would bring:
			// a pixel aside each time, since a pointer that stays put sends none.
			nudge = 1 - nudge;
			await page.mouse.move((drawn.over?.x ?? 0) + nudge, drawn.over?.y ?? 0);
		}
		expect(drawn.caughtUp && drawn.end).toBe(true);
	}).toPass({ intervals: [50] });
	return [...names].sort(([a], [b]) => a - b).map(([, each]) => each);
};

/**
 * The alert rows the table labelled `label` draws now, by row index; whether
 * they reach both edges of the screen, so none is left out between two reads
 * half a screen apart; and whether the page is at its end with the last of
 * them on screen.
 */
const drawnRows = (page: Page, label: string) =>
	page.evaluate((name) => {
		const table = [...document.querySelectorAll("table")].find(
			(each) => each.getAttribute("aria-label") === name,
		);
		const rows = [
			...(table?.querySelectorAll<HTMLElement>("tbody tr[aria-rowindex]") ??
				[]),
		];
		const index = (row: HTMLElement | undefined) =>
			Number(row?.getAttribute("aria-rowindex"));
		const names: [number, string][] = [];
		for (const row of rows) {
			const expand = row
				.querySelector("button[aria-label^='Expand ']")
				?.getAttribute("aria-label");
			if (expand) {
				names.push([index(row), expand.slice("Expand ".length)]);
			}
		}
		const first = rows.at(0);
		const lastRow = rows.at(-1);
		const box = table?.getBoundingClientRect();
		const top = Math.max(
			0,
			table?.tBodies[0]?.getBoundingClientRect().top ?? 0,
		);
		// A point over the table on screen.
		const over =
			box && box.bottom > 0 && box.top < window.innerHeight
				? {
						x: box.left + box.width / 2,
						y:
							(Math.max(box.top, 0) +
								Math.min(box.bottom, window.innerHeight)) /
							2,
					}
				: undefined;
		// The page's end, not the table's count, which may name a row never drawn.
		const bottom =
			window.scrollY + window.innerHeight >=
			document.documentElement.scrollHeight - 1;
		const lastBottom = lastRow?.getBoundingClientRect().bottom ?? 0;
		// No spacer below the last row drawn: it is the last row the table holds.
		const last =
			(table?.tBodies[0]?.getBoundingClientRect().bottom ?? 0) - lastBottom <=
			1;
		const caughtUp =
			first !== undefined &&
			first.getBoundingClientRect().top <= top + 1 &&
			(last || lastBottom >= window.innerHeight);
		const end = bottom && last && lastBottom <= window.innerHeight;
		return { names, caughtUp, end, over, half: window.innerHeight / 2 };
	}, label);
