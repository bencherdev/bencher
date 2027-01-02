/// <reference types="vitest/config" />
import { execFile } from "node:child_process";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { playwright } from "@vitest/browser-playwright";
import { getViteConfig } from "astro/config";
import solid from "vite-plugin-solid";
import { configDefaults } from "vitest/config";
import type { CDPSession } from "playwright";
import type { BrowserCommand, BrowserCommandContext } from "vitest/node";

const CONSOLE = fileURLToPath(new URL(".", import.meta.url));

/** The package `npm run wasm` builds. */
const BENCHER_VALID = fileURLToPath(
	new URL("../../lib/bencher_valid/pkg", import.meta.url),
);

/**
 * How long `expect.poll` waits, enough for a busy machine: a wait ends once it is met.
 * It looks at once, and sleeps for `interval` before each further look.
 */
const WAIT = { poll: { timeout: 15_000, interval: 10 } };

/**
 * Compiles Sass in a process of its own. Vite compiles it in this one, which
 * every command of a browser's test goes through, so Bulma's would hold each
 * page still for seconds.
 */
const sassApart = {
	name: "sass-apart",
	enforce: "pre" as const,
	load: async (id: string) =>
		id.endsWith(".scss")
			? (
					await promisify(execFile)(
						process.execPath,
						[
							"node_modules/sass/sass.js",
							"--load-path=node_modules",
							"--quiet",
							id,
						],
						{ cwd: CONSOLE, maxBuffer: 2 ** 26 },
					)
				).stdout
			: undefined,
};

const CHROMIUM_TESTS = "src/**/*.chromium.test.{ts,tsx}";

/** The tests of what opens at a place that the page's width decides, which a scroll bar changes. */
const SCROLLBAR_TESTS = [
	"src/next/ui/{Menu,Tooltip}.chromium.test.tsx",
	"src/next/docs/menus.chromium.test.ts",
];

/** Rest the mouse at the page's corner, where a fresh page has it, its buttons up. */
const restPointer: BrowserCommand<[]> = async ({ page }) => {
	await page.mouse.up();
	await page.mouse.up({ button: "right" });
	await page.mouse.move(0, 0);
};

/** Press a button of the mouse, by default its main one, where the mouse is. */
const mouseDown: BrowserCommand<[button?: "left" | "right"]> = async (
	{ page },
	button = "left",
) => {
	await page.mouse.down({ button });
};

/** Release the mouse's main button where the mouse is. */
const mouseUp: BrowserCommand<[]> = async ({ page }) => {
	await page.mouse.up();
};

/**
 * A touch event the browser takes as real fingers, each point in the test
 * page's CSS pixels. The browser works by difference from the fingers already
 * down: `touchStart` presses only the points not yet down, `touchMove` moves
 * the points given and presses any not yet down as new fingers, `touchEnd`
 * lifts the points given, or every finger when given none, and
 * `touchCancel` cancels every finger. The browser times the event `wait`
 * milliseconds after the finger event before it, however long the machine
 * took: from a busy machine's uneven steps it can read a flick in a pinch,
 * and then a tap soon after sends no click.
 */
const touch: BrowserCommand<
	[
		type: "touchStart" | "touchMove" | "touchEnd" | "touchCancel",
		points: { id: number; x: number; y: number }[],
		wait?: number,
	]
> = async (context, type, points, wait = 30) => {
	const { session, place, timestamp } = await touchscreen(context, wait);
	await session.send("Input.dispatchTouchEvent", {
		type,
		touchPoints: points.map(place),
		timestamp,
	});
};

/**
 * 1 finger's tap at a point in the test page's CSS pixels, `wait` milliseconds
 * after the finger event before it. Its 2 events leave together: a finger a
 * busy machine holds down for longer becomes a long press.
 */
const tap: BrowserCommand<
	[point: { id: number; x: number; y: number }, wait: number]
> = async (context, point, wait) => {
	const { session, place, timestamp } = await touchscreen(context, wait);
	await Promise.all([
		session.send("Input.dispatchTouchEvent", {
			type: "touchStart",
			touchPoints: [place(point)],
			timestamp,
		}),
		session.send("Input.dispatchTouchEvent", {
			type: "touchEnd",
			touchPoints: [],
			timestamp,
		}),
	]);
};

/** The page's touch input, its next event's time, and where a point in the test page's CSS pixels sits on it. */
const touchscreen = async (
	{ page, frame }: BrowserCommandContext,
	wait: number,
) => {
	const inner = await frame();
	const box = await (await inner.frameElement()).boundingBox();
	const { width, opened } = await inner.evaluate(() => ({
		width: window.innerWidth,
		opened: performance.timeOrigin,
	}));
	const scale = box ? box.width / width : 1;
	let screen = touchscreens.get(page);
	if (!screen) {
		screen = { session: await page.context().newCDPSession(page), now: 0 };
		touchscreens.set(page, screen);
	}
	// A page gives an event timed before it opened the time 0.
	screen.now = Math.max(screen.now, opened) + wait;
	return {
		session: screen.session,
		timestamp: screen.now / 1000,
		place: ({ id, x, y }: { id: number; x: number; y: number }) => ({
			id,
			x: (box?.x ?? 0) + x * scale,
			y: (box?.y ?? 0) + y * scale,
		}),
	};
};
// The browser holds the fingers down per session, so every touch of a page goes through one, on 1 clock that only touches move.
const touchscreens = new WeakMap<
	object,
	{ session: CDPSession; now: number }
>();

/** The accessibility tree under `selector` as Playwright reads it, names and all. */
const ariaSnapshot: BrowserCommand<[selector: string]> = async (
	{ frame },
	selector,
) => (await frame()).locator(selector).ariaSnapshot();

export default getViteConfig({
	test: {
		/* for example, use global to avoid globals imports (describe, test, expect): */
		// globals: true,
		includeSource: ["../../lib/bencher_valid"],
		projects: [
			{
				extends: true,
				test: {
					name: "unit",
					expect: WAIT,
					// Some read every source of the site, which a busy disk makes slow.
					testTimeout: 60_000,
					exclude: [...configDefaults.exclude, CHROMIUM_TESTS],
				},
			},
			{
				// Solid alone, since the site's WASM plugin fails when two projects start it at once.
				plugins: [sassApart, solid()],
				resolve: {
					dedupe: ["solid-js", "solid-js/web", "solid-js/store"],
					// As that plugin finds it.
					alias: { bencher_valid: BENCHER_VALID },
				},
				server: {
					fs: {
						// The MCP App's test reads the page the MCP server serves.
						allow: [
							".",
							"../../packages/ui",
							"../../plus/api_mcp/ui",
							BENCHER_VALID,
						],
					},
				},
				test: {
					name: "browser",
					expect: WAIT,
					testTimeout: 30_000,
					include: [CHROMIUM_TESTS],
					provide: {
						speedFactor: Number(process.env.BENCHER_SPEED_FACTOR ?? 1),
					},
					setupFiles: ["src/next/pointer.setup.ts"],
					browser: {
						enabled: true,
						provider: playwright(),
						headless: true,
						instances: [
							{
								browser: "chromium",
								exclude: [...configDefaults.exclude, ...SCROLLBAR_TESTS],
							},
							{
								browser: "chromium",
								name: "browser (scroll bars)",
								include: SCROLLBAR_TESTS,
								// Playwright hides every scroll bar.
								provider: playwright({
									launchOptions: { ignoreDefaultArgs: ["--hide-scrollbars"] },
								}),
							},
						],
						commands: {
							restPointer,
							mouseDown,
							mouseUp,
							touch,
							tap,
							ariaSnapshot,
						},
					},
				},
			},
		],
	},
});
