// Plain JavaScript, since `astro.config.mjs` loads it before anything compiles.
import { basename } from "node:path";
import { fileURLToPath } from "node:url";

/** The version for Bencher Cloud's Worker of each module that Node has another of, beside it. */
const RUNTIMES = [
	new URL("../directory/documentRuntime.cloudflare.ts", import.meta.url),
	new URL("../docs/search/searchRuntime.cloudflare.ts", import.meta.url),
].map((url) => fileURLToPath(url));

/**
 * Build the Worker with its own versions of the modules that import what Node
 * does not have.
 *
 * @returns {import("astro").AstroIntegration}
 */
const cloudflareRuntime = () => ({
	name: "bencher-cloudflare-runtime",
	hooks: {
		"astro:config:setup": ({ config, updateConfig }) => {
			if (config.adapter?.name !== "@astrojs/cloudflare") {
				return;
			}
			updateConfig({
				vite: {
					resolve: {
						alias: RUNTIMES.map((replacement) => ({
							find: `./${basename(replacement, ".cloudflare.ts")}`,
							replacement,
						})),
					},
				},
			});
		},
	},
});

export default cloudflareRuntime;
