import { fileURLToPath } from "node:url";
import { runnerImport } from "vite";
import solid from "vite-plugin-solid";

// The refresh reads each plot with the console's own modules, which Node cannot
// load as they are.
const main = new URL("./src/next/directory/main.ts", import.meta.url);
await runnerImport(fileURLToPath(main), {
	plugins: [solid({ ssr: true })],
	resolve: {
		dedupe: ["solid-js", "solid-js/web"],
		noExternal: [/^@bencherdev\/ui\//],
	},
});
