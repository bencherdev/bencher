import { defineConfig } from "vitest/config";

/** Checks of the files the console's build wrote, which `npm run built` runs. */
export default defineConfig({
	test: {
		include: ["built/**/*.built.ts"],
		testTimeout: 300_000,
	},
});
