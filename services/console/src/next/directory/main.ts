import { readFile, writeFile } from "node:fs/promises";
import { readDocument } from "./document";
import { PROJECTS } from "./projects";
import { refresh } from "./refresh";

// `npm run explore`: refreshes the document that the Explore page draws.

const FILE = new URL("./document.json", import.meta.url);

const { GH_TOKEN, BENCHER_API_KEY } = process.env;
if (!GH_TOKEN) {
	throw new Error("Set GH_TOKEN to a GitHub token");
}
if (!BENCHER_API_KEY) {
	console.warn(
		"BENCHER_API_KEY is not set: each project keeps its number of runs",
	);
}
const last = readDocument(await readFile(FILE, "utf8").catch(() => undefined));
if (!last) {
	console.warn("There is no last document to read: starting from nothing");
}
const { document, failures, warnings } = await refresh(
	PROJECTS,
	last ?? { projects: [] },
	{
		fetch,
		githubToken: GH_TOKEN,
		bencherKey: BENCHER_API_KEY || undefined,
		now: Date.now(),
	},
);
// 1 line for each project, so a diff says which changed.
await writeFile(
	FILE,
	`{"projects":[\n${document.projects.map((project) => JSON.stringify(project)).join(",\n")}\n]}\n`,
);
for (const { slug, reason } of warnings) {
	console.warn(`${slug} lost a line: ${reason}`);
}
for (const { slug, reason } of failures) {
	console.error(`${slug} keeps what it had, if anything: ${reason}`);
}
if (failures.length > 0) {
	process.exitCode = 1;
}
