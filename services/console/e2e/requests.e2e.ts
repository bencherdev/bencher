import { subscribe, unsubscribe } from "node:diagnostics_channel";
import { expect, signedOut, test } from "./fixtures";
import { fromConsole } from "./session";

test.use({ storageState: signedOut });

const VERSION = "/v0/server/version";
const RELAYED = `/api${VERSION}`;
/** Node's `fetch` that keeps its connections opens a second one before it uses the first again. */
const TIMES = 4;

// Kills a request of the suite's own that takes a connection another one used,
// which the server may be about to close.
test("each request of the suite's own opens a connection", async ({
	page,
	request,
}) => {
	await page.goto("/auth/email");
	await page.route(`**${RELAYED}`, async (route) =>
		route.fulfill({ response: await route.fetch() }),
	);
	let opened = 0;
	const count = () => {
		opened++;
	};
	subscribe("net.client.socket", count);
	try {
		for (const [name, ask] of [
			["fetch", () => fromConsole("GET", VERSION)],
			["request", () => request.get(RELAYED)],
			["page.request", () => page.request.get(RELAYED)],
			[
				"route.fetch",
				() =>
					page.evaluate(async (path) => {
						await (await fetch(path)).text();
					}, RELAYED),
			],
		] as const) {
			opened = 0;
			for (let time = 0; time < TIMES; time++) {
				await ask();
			}
			expect(opened, name).toBe(TIMES);
		}
	} finally {
		unsubscribe("net.client.socket", count);
	}
});
