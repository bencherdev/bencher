import { afterEach, describe, expect, test, vi } from "vitest";
import { currentDocument } from "./current";
import repository from "./document.json";
import { readStored } from "./documentRuntime";

vi.mock("./documentRuntime", () => ({ readStored: vi.fn() }));

const [first, second] = repository.projects;
const STORED = JSON.stringify({ projects: [second, first] });

describe("the document that the page draws", () => {
	// Kills a page that never shows a refresh.
	test("is the one that the last refresh wrote", async () => {
		vi.mocked(readStored).mockResolvedValue(STORED);
		expect(await currentDocument()).toEqual(JSON.parse(STORED));
	});

	// Kills a page that is empty or an error when the stored document is.
	test.each([
		["there is no Workers KV or no document in it", async () => undefined],
		[
			"the read fails",
			async () => {
				throw new Error("KV GET failed: 503");
			},
		],
		["it is cut", async () => STORED.slice(0, -9)],
		["it holds no project", async () => '{"projects":[]}'],
		[
			"it has another schema",
			async () => JSON.stringify({ projects: [{ ...first, plot: undefined }] }),
		],
		[
			"it has a last run that no date holds",
			async () => JSON.stringify({ projects: [{ ...first, lastRun: 9e12 }] }),
		],
	])("is the repository's when %s", async (_, read) => {
		vi.mocked(readStored).mockImplementation(read);
		expect(await currentDocument()).toEqual(repository);
	});
});

describe("the Worker's read", () => {
	afterEach(() => {
		vi.doUnmock("cloudflare:workers");
		vi.resetModules();
	});

	const readWith = async (env: object) => {
		vi.doMock("cloudflare:workers", () => ({ env }));
		const { readStored } = await import("./documentRuntime.cloudflare");
		return readStored();
	};

	// Kills a page that asks Workers KV's central store for each request, or that
	// shows a refresh long after it.
	test("may be 5 minutes old", async () => {
		const get = vi.fn(async () => STORED);
		expect(await readWith({ EXPLORE: { get } })).toBe(STORED);
		expect(get).toHaveBeenCalledExactlyOnceWith("document", { cacheTtl: 300 });
	});

	// Kills an error on the dev site, which has no Workers KV, and before the first refresh.
	test("is nothing with no namespace, and with no document", async () => {
		expect(await readWith({})).toBeUndefined();
		vi.resetModules();
		expect(
			await readWith({ EXPLORE: { get: async () => null } }),
		).toBeUndefined();
	});
});
