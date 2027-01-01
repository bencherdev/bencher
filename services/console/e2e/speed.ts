import { gzipSync } from "node:zlib";
import type { Page, Route } from "@playwright/test";
import { RELAY, expect, settle, tabRow, test } from "./fixtures";

/** What a load or a navigation cost, as the speed ceilings measure it. */
export interface Cost {
	/**
	 * API requests answered before the first contentful paint: data the first
	 * paint could have waited on. Which starts first, a request or the paint,
	 * is a race between script and renderer, so starts are not counted.
	 */
	apiAnswersBeforePaint: number;
	/** API requests started since the mark. */
	apiRequests: number;
	/** The longest chain of API requests: a request starting after another finished is the next round. */
	apiRounds: number;
	/** Cumulative layout shift since the page loaded, in frames that moved anything outside the shell. */
	cls: number;
	/**
	 * Cumulative layout shift in frames that moved only the shell, such as the
	 * Alerts tab's count arriving on a cold load.
	 */
	shellShift: number;
	/**
	 * Same origin JavaScript started since the mark and, on a load, before the
	 * load event, gzipped at level 9: what the page needs to run.
	 */
	jsBytes: number;
	/**
	 * Same origin JavaScript started after the load event, or on a navigation
	 * after the console's idle load mark: what waits for idle.
	 */
	deferredJsBytes: number;
	/** Same origin stylesheets started since the mark, each a request the first paint waits on. */
	stylesheets: number;
	/** Those stylesheets, gzipped at level 9. */
	cssBytes: number;
	/**
	 * The HTML document as the server sent it, gzipped at level 9, less the
	 * Sentry tags this build's server writes and with one API origin, so it
	 * counts what production ships and holds from request to request.
	 */
	htmlBytes: number;
	/**
	 * Every inline script in that document, uncompressed: what the browser
	 * parses and runs before it can paint.
	 */
	inlineScriptBytes: number;
	/**
	 * Modules the page loaded before the load event that its document did not
	 * name, each found only once the module importing it arrived.
	 */
	lateModules: number;
	/**
	 * The longest chain of same origin scripts in what `jsBytes` counts: a
	 * script starting after another finished is the next round. Held with
	 * `holdScripts`, scripts asked for together always overlap.
	 */
	scriptRounds: number;
}

declare global {
	interface Window {
		__layoutShift?: number;
		__shellShift?: number;
	}
}

/** Keep a measured cost with the test, and print it. */
export const report = (name: string, cost: Cost) => {
	test
		.info()
		.annotations.push({ type: name, description: JSON.stringify(cost) });
	console.log(`${name}: ${JSON.stringify(cost)}`);
};

/** Sum the layout shifts the reader did not cause, from the first paint on, the shell's own apart. */
export const observeLayoutShift = (page: Page) =>
	page.addInitScript(() => {
		window.__layoutShift = 0;
		window.__shellShift = 0;
		new PerformanceObserver((list) => {
			for (const entry of list.getEntries()) {
				const shift = entry as PerformanceEntry & {
					value: number;
					hadRecentInput: boolean;
					sources?: { node?: Node | null }[];
				};
				if (shift.hadRecentInput) {
					continue;
				}
				const sources = shift.sources ?? [];
				const shell =
					sources.length > 0 &&
					sources.every(({ node }) =>
						(node instanceof Element ? node : node?.parentElement)?.closest(
							".shell",
						),
					);
				if (shell) {
					window.__shellShift = (window.__shellShift ?? 0) + shift.value;
				} else {
					window.__layoutShift = (window.__layoutShift ?? 0) + shift.value;
				}
			}
		}).observe({ type: "layout-shift", buffered: true });
	});

/**
 * Keep the page's load event ahead of what a load leaves for later, as it is on
 * a fast machine: the API answers each request `delay` ms after it, and later
 * by as much as the event came after the first, and no idle moment, no timer,
 * and no answer the browser stored comes before the event. So no answer of the
 * API comes before the first paint, and code that waits for an answer, a stored
 * one too, or for idle never counts as what the page needs to run.
 */
export const loadFirst = async (
	page: Page,
	answer: (route: Route) => Promise<void> = (route) => route.continue(),
	delay: (url: string) => number = () => 500,
) => {
	await page.addInitScript(() => {
		const whenIdle = window.requestIdleCallback.bind(window);
		window.requestIdleCallback = (work, options) =>
			whenIdle((deadline) => {
				if (document.readyState === "complete") {
					work(deadline);
				} else {
					window.addEventListener("load", () => whenIdle(work, options), {
						once: true,
					});
				}
			}, options);
		// The app draws once its stored answers are read, or a timer gives them up,
		// so a timer set before the event also runs a second late.
		const wait = window.setTimeout.bind(window);
		window.setTimeout = ((work: () => void, ms = 0) => {
			if (document.readyState === "complete") {
				return wait(work, ms);
			}
			const late = ms + 1000;
			return wait(() => {
				if (document.readyState === "complete") {
					work();
				} else {
					window.addEventListener("load", () => wait(work, late), {
						once: true,
					});
				}
			}, late);
		}) as typeof window.setTimeout;
		const open = indexedDB.open.bind(indexedDB);
		indexedDB.open = (name, version) => {
			const request = open(name, version);
			request.addEventListener("success", (event) => {
				if (document.readyState !== "complete") {
					event.stopImmediatePropagation();
					window.addEventListener(
						"load",
						() => request.dispatchEvent(new Event("success")),
						{ once: true },
					);
				}
			});
			return request;
		};
	});
	let late: Promise<number> | undefined;
	await page.route(`${RELAY}/**`, async (route) => {
		const asked = Date.now();
		late ??= page.waitForLoadState("load").then(() => Date.now() - asked);
		const answers = asked + delay(route.request().url()) + (await late);
		await new Promise((resolve) => setTimeout(resolve, answers - Date.now()));
		await answer(route);
	});
};

/** A point on the page's own clock to measure a navigation from. */
export const mark = (page: Page) => page.evaluate(() => performance.now());

/** Hold every same origin script 200 ms from now on, so one asked for only once its importer arrived starts a round of its own. */
export const holdScripts = (page: Page) => {
	const { origin } = new URL(page.url());
	return page.route(
		(url) => url.origin === origin && url.pathname.endsWith(".js"),
		async (route) => {
			await new Promise((resolve) => setTimeout(resolve, 200));
			await route.continue();
		},
	);
};

/** Wait until the page has loaded and the browser has had an idle moment. */
export const loadedAndIdle = (page: Page) =>
	page.evaluate(
		() =>
			new Promise<void>((resolve) => {
				const idle = () => requestIdleCallback(() => resolve());
				if (document.readyState === "complete") {
					idle();
				} else {
					window.addEventListener("load", idle, { once: true });
				}
			}),
	);

/** The page is up, its deferred work has started, and the network is quiet; the project's Alerts tab reads `alerts`. */
export const ready = async (page: Page, alerts = "Alerts 1 active") => {
	await expect(
		tabRow(page).getByRole("link", { name: alerts, exact: true }),
	).toBeVisible();
	await loadedAndIdle(page);
	await settle(page);
};

export const measure = async (
	page: Page,
	apiUrl: string,
	since = 0,
	/** The document the load opened, when the app has since moved to another page. */
	opened = page.url(),
): Promise<Cost> => {
	const timing = await page.evaluate(
		([api, from]) => {
			const paint = performance.getEntriesByName("first-contentful-paint")[0];
			const navigation = performance.getEntriesByType("navigation")[0] as
				| PerformanceNavigationTiming
				| undefined;
			const resources = performance
				.getEntriesByType("resource")
				.filter(
					(entry) => entry.startTime >= from,
				) as PerformanceResourceTiming[];
			return {
				paint: paint?.startTime ?? Number.POSITIVE_INFINITY,
				loaded: navigation?.loadEventStart || Number.POSITIVE_INFINITY,
				idle:
					performance
						.getEntriesByName("console:idle-load")
						.find((mark) => mark.startTime >= from)?.startTime ??
					Number.POSITIVE_INFINITY,
				api: resources
					.filter((entry) => entry.name.startsWith(api))
					.map((entry) => ({ start: entry.startTime, end: entry.responseEnd })),
				scripts: resources
					.filter((entry) => {
						const url = new URL(entry.name);
						return (
							url.origin === location.origin && url.pathname.endsWith(".js")
						);
					})
					.map((entry) => ({
						url: entry.name,
						start: entry.startTime,
						end: entry.responseEnd,
					})),
				styles: resources
					.map((entry) => new URL(entry.name))
					.filter(
						(url) =>
							url.origin === location.origin && url.pathname.endsWith(".css"),
					)
					.map((url) => url.href),
				cls: window.__layoutShift ?? 0,
				shellShift: window.__shellShift ?? 0,
			};
		},
		[apiUrl, since] as const,
	);

	// What the server sent, before any script added links of its own.
	const documentUrl = new URL(opened, page.url()).href;
	const served = async () =>
		(await (await page.request.get(documentUrl)).body()).toString("utf8");
	const html = await served();
	const shipped = shippedHtml(html, apiUrl);
	expect(
		shippedHtml(await served(), apiUrl),
		"the document changes from request to request",
	).toBe(shipped);
	const inlineScripts = [
		...html.matchAll(/<script\b(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/g),
	].map(([, body]) => body ?? "");
	const named = new Set(
		[...html.matchAll(/<(?:link|script)\b[^>]*\b(?:href|src)="([^"]+\.js)"/g)]
			.map(([, path]) => path)
			.filter((path): path is string => path !== undefined)
			.map((path) => new URL(path, page.url()).href),
	);

	const gzipped = async (urls: string[]) => {
		let bytes = 0;
		for (const url of new Set(urls)) {
			const body = await (await page.request.get(url)).body();
			bytes += gzipSync(body, { level: 9 }).length;
		}
		return bytes;
	};
	// A navigation has no load event, so the console's idle load marks where its deferred code starts.
	const beforeLoad = (script: { start: number }) =>
		script.start < (since > 0 ? timing.idle : timing.loaded);
	const critical = timing.scripts.filter(beforeLoad);
	const deferred = timing.scripts.filter((script) => !beforeLoad(script));

	return {
		apiAnswersBeforePaint: timing.api.filter(
			(request) => request.end < timing.paint,
		).length,
		apiRequests: timing.api.length,
		apiRounds: rounds(timing.api),
		cls: timing.cls,
		shellShift: timing.shellShift,
		jsBytes: await gzipped(critical.map((script) => script.url)),
		deferredJsBytes: await gzipped(deferred.map((script) => script.url)),
		stylesheets: new Set(timing.styles).size,
		cssBytes: await gzipped(timing.styles),
		htmlBytes: gzipSync(shipped, { level: 9 }).length,
		inlineScriptBytes: inlineScripts.reduce(
			(bytes, body) => bytes + Buffer.byteLength(body),
			0,
		),
		lateModules: new Set(
			critical.map((script) => script.url).filter((url) => !named.has(url)),
		).size,
		scriptRounds: rounds(critical),
	};
};

const shippedHtml = (html: string, apiUrl: string) =>
	html
		.replace(
			/<meta name="(?:sentry-trace|baggage|sentry-route-name)"[^>]*>/g,
			"",
		)
		.replaceAll(apiUrl, "https://api.bencher.dev");

const rounds = (requests: { start: number; end: number }[]) => {
	const sorted = [...requests].sort((a, b) => a.start - b.start);
	const depth: number[] = [];
	for (const [i, request] of sorted.entries()) {
		const before = sorted
			.slice(0, i)
			.map((earlier, j) =>
				earlier.end <= request.start ? (depth[j] ?? 0) : 0,
			);
		depth.push(1 + Math.max(0, ...before));
	}
	return Math.max(0, ...depth);
};
