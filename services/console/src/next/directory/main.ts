import { readFile, writeFile } from "node:fs/promises";
import { readDocument } from "./document";
import { PROJECTS } from "./projects";
import { faultOf, refresh } from "./refresh";
import { cloudStore, type Store } from "./store";

// `npm run explore`: refreshes the repository's copy of the document that the
// Explore page draws, or with `-- --cloud`, the one that Bencher Cloud's reads.

const FILE = new URL("./document.json", import.meta.url);

const {
	GH_TOKEN,
	BENCHER_API_KEY,
	CLOUDFLARE_ACCOUNT_ID = "",
	CLOUDFLARE_API_TOKEN = "",
} = process.env;
const cloud = process.argv.includes("--cloud");
const unset = Object.entries({
	GH_TOKEN,
	...(cloud && {
		BENCHER_API_KEY,
		CLOUDFLARE_ACCOUNT_ID,
		CLOUDFLARE_API_TOKEN,
	}),
}).flatMap(([name, value]) => (value ? [] : [name]));
if (!GH_TOKEN || unset.length > 0) {
	throw new Error(
		`Set ${unset.join(", ")}${cloud ? ": explore.yml reads each from a secret" : ""}`,
	);
}
if (!BENCHER_API_KEY) {
	console.warn(
		"BENCHER_API_KEY is not set: each project keeps its number of runs",
	);
}
const repository: Store = {
	read: () => readFile(FILE, "utf8").catch(() => undefined),
	write: (text) => writeFile(FILE, text),
};
const store = cloud
	? cloudStore({
			fetch,
			accountId: CLOUDFLARE_ACCOUNT_ID,
			token: CLOUDFLARE_API_TOKEN,
		})
	: repository;
const last = readDocument(await store.read());
if (!last) {
	console.warn(
		`There is no last document to read: starting from ${cloud ? "the repository's" : "nothing"}`,
	);
}
const previous = last ??
	readDocument(await repository.read()) ?? { projects: [] };
const { document, removed, failures, warnings } = await refresh(
	PROJECTS,
	previous,
	{
		fetch,
		githubToken: GH_TOKEN,
		bencherKey: BENCHER_API_KEY || undefined,
		now: Date.now(),
	},
);
for (const { slug, reason } of warnings) {
	console.warn(`${slug} lost a line: ${reason}`);
}
for (const { slug, reason } of failures) {
	console.error(`${slug} keeps what it had, if anything: ${reason}`);
}
for (const { slug, reason } of removed) {
	console.error(
		`${slug} is off the page: ${reason}. Take it off the list, or give it another plot`,
	);
}
// 1 line for each project, so a diff says which changed.
const text = `{"projects":[\n${document.projects.map((project) => JSON.stringify(project)).join(",\n")}\n]}\n`;
const fault = faultOf(text, previous, PROJECTS);
if (fault) {
	throw new Error(`The document is not written: ${fault}`);
}
await store.write(text);
console.log(`Wrote ${document.projects.length} projects`);
if (failures.length > 0 || removed.length > 0) {
	process.exitCode = 1;
}
