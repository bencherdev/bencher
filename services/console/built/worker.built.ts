import { readdirSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";

const SERVER = fileURLToPath(new URL("../dist/server/", import.meta.url));

/** The most the Worker's modules take, of the 64 MB that Cloudflare uploads and the 128 MB it runs in. */
const MAX_BYTES = 10_000_000;

// Kills a server route that brings the static pages into the Worker, as one
// that reads a content collection does.
test("the Worker leaves out the static pages", () => {
	const bytes = readdirSync(SERVER, { recursive: true })
		.map(String)
		.filter((file) => /\.m?js$/.test(file))
		.reduce((sum, file) => sum + statSync(`${SERVER}${file}`).size, 0);
	expect(bytes).toBeGreaterThan(0);
	expect(bytes).toBeLessThan(MAX_BYTES);
});
