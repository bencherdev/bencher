import { defineConfig } from "vitest/config";

/** Checks of the files the console's build wrote, which `npm run built` runs. */
export default defineConfig({
	test: {
		include: ["built/**/*.built.ts"],
		testTimeout: 300_000,
		// Explore's Worker starts in one, beside the checks that read every page.
		hookTimeout: 300_000,
	},
});
