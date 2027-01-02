import { readFileSync } from "node:fs";
import { defineConfig, devices } from "@playwright/test";

// `cargo test-console e2e` starts the API and the console, seeds the API, and
// points this at the seed it wrote.
const seed = process.env.BENCHER_E2E_SEED;
const baseURL = seed
	? JSON.parse(readFileSync(seed, "utf8")).console_url
	: undefined;

const FRAME = "**/frame.e2e.ts";

export default defineConfig({
	testDir: "./e2e",
	testMatch: "**/*.e2e.ts",
	fullyParallel: true,
	forbidOnly: !!process.env.CI,
	// 1 for each of a CI runner's cores.
	workers: process.env.CI ? 4 : "50%",
	retries: 0,
	reporter: process.env.CI
		? [
				["list"],
				["github"],
				["json", { outputFile: "test-results/report.json" }],
			]
		: "list",
	use: {
		baseURL,
		trace: "retain-on-failure",
	},
	projects: [
		{
			name: "chromium",
			testIgnore: FRAME,
			use: { ...devices["Desktop Chrome"] },
		},
		// A budget in real time, so it runs once no other test shares the cores.
		{
			name: "frame",
			testMatch: FRAME,
			dependencies: ["chromium"],
			use: { ...devices["Desktop Chrome"] },
		},
	],
});
