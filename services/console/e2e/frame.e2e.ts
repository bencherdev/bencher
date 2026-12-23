import { expect, RELAY, seed, signedIn, test } from "./fixtures";
import { explore, twoLines, twoLinesShown } from "./explore";
import ceilings from "./speed-ceilings.json" with { type: "json" };
import { type Cost, mark, measure, ready, report } from "./speed";

const { hashbrown } = seed.projects;

test.use({ storageState: signedIn(seed.member) });

// Kills a key toggle that refetches, rebuilds the plot, or does more than one
// 120 Hz frame of work through the link it writes.
test("an Explore key toggle fits in a frame", async ({ page, request }) => {
	await page.goto(explore(hashbrown.slug, (await twoLines(request)).query));
	await twoLinesShown(page);
	await ready(page);

	const since = await mark(page);
	const times = await page.evaluate(async () => {
		const toggle = /^sse4\.2.*: (hide|show) its line$/;
		const button = () =>
			[...document.querySelectorAll("button")].find((each) =>
				toggle.test(each.getAttribute("aria-label") ?? ""),
			);
		// A message is a task of its own that no timer clamp delays, so a wait
		// for the redraw measures the work and not the browser's timers.
		const nextTask = () =>
			new Promise<void>((resolve) => {
				const channel = new MessageChannel();
				channel.port1.onmessage = () => resolve();
				channel.port2.postMessage(null);
			});
		const nextFrame = () =>
			new Promise<void>((resolve) =>
				requestAnimationFrame(() => requestAnimationFrame(() => resolve())),
			);
		const canvas = document.querySelector("figure canvas");
		const spent: number[] = [];
		for (let round = 0; round < 9; round++) {
			const before = button()?.getAttribute("aria-label");
			const start = performance.now();
			button()?.click();
			while (button()?.getAttribute("aria-label") === before) {
				await nextTask();
			}
			spent.push(performance.now() - start);
			await nextFrame();
		}
		return {
			times: spent.sort((a, b) => a - b),
			kept: canvas?.isConnected === true,
		};
	});
	const median =
		times.times[Math.floor(times.times.length / 2)] ?? Number.POSITIVE_INFINITY;
	report("explore key toggle", { median, ...times } as unknown as Cost);
	// The plot redraws in place rather than building itself again.
	expect(times.kept).toBe(true);
	expect(median).toBeLessThanOrEqual(ceilings.exploreKeyToggle.ms);
	const cost = await measure(page, RELAY, since);
	expect(cost.apiRequests).toBe(0);
});
