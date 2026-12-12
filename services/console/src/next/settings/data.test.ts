import { QueryClient } from "@tanstack/solid-query";
import { describe, expect, test } from "vitest";
import {
	type JsonConsoleProject,
	type JsonConsoleUserProject,
	type JsonProject,
	type JsonProjectKey,
	type JsonToken,
	Visibility,
} from "../../types/bencher";
import type { Api } from "../api";
import type { Page } from "../list/pages";
import type { KeyRow } from "./keys";
import {
	VERSION_KEY,
	readShell,
	rememberShell,
	rememberedVersion,
} from "../memory";
import { ORGANIZATIONS_PATH, projectPath } from "../paths";
import {
	addKey,
	applyPatch,
	forgetSlug,
	newestHome,
	keysPage,
	projectKeys,
	revokeKey,
	settleProject,
} from "./data";

const project: JsonProject = {
	uuid: "p",
	organization: "o",
	name: "Hashbrown",
	slug: "hashbrown",
	url: "https://github.com/pompeii-llc/hashbrown",
	visibility: Visibility.Public,
	bmf_version: 1,
	created: "2026-09-01T00:00:00Z",
	modified: "2026-09-01T00:00:00Z",
};

const bootstrap: JsonConsoleProject = {
	project,
	organization: { uuid: "o", name: "Pompeii LLC", slug: "pompeii-llc" },
	permissions: {
		view: true,
		create: true,
		edit: true,
		delete: true,
		manage: true,
	},
	active_alerts: 1,
	active_changepoints: 0,
	plots: 0,
};

const storage = () => {
	const map = new Map<string, string>();
	return {
		getItem: (key: string) => map.get(key) ?? null,
		setItem: (key: string, value: string) => {
			map.set(key, value);
		},
		removeItem: (key: string) => {
			map.delete(key);
		},
	};
};

const shell = (client: QueryClient, slug: string) =>
	client.getQueryData<JsonConsoleProject>(["console", "project", slug]);

describe("a save", () => {
	// Kills a rename that waits for the API before the shell shows it, a slug
	// shown before the API takes it, and an undo that leaves the refused change
	// behind.
	test("shows the change at once and the undo puts the project back", () => {
		const client = new QueryClient();
		client.setQueryData(["console", "project", "hashbrown"], bootstrap);

		const undo = applyPatch(client, "hashbrown", {
			name: "Hash Browns",
			url: null,
			slug: "hash-browns",
		});
		expect(shell(client, "hashbrown")?.project.name).toBe("Hash Browns");
		// A slug moves only once the API agrees, since links and runs name it.
		expect(shell(client, "hashbrown")?.project.slug).toBe("hashbrown");
		expect(shell(client, "hashbrown")?.project.url).toBeUndefined();
		expect(shell(client, "hashbrown")?.permissions).toEqual(
			bootstrap.permissions,
		);

		undo();
		expect(shell(client, "hashbrown")).toEqual(bootstrap);
	});

	// Kills a slug change that leaves the new page to load from nothing, or
	// without its version for a classic link.
	test("that moves the slug holds the answer under the new slug, with its version", () => {
		const client = new QueryClient();
		client.setQueryData(["console", "project", "hashbrown"], bootstrap);
		const store = storage();
		const moved = { ...project, slug: "hash-browns" };

		settleProject(client, store, "hashbrown", moved);
		expect(shell(client, "hash-browns")).toEqual({
			...bootstrap,
			project: moved,
		});
		expect(rememberedVersion(store, "hash-browns")).toBe(1);
	});
});

describe("forgetSlug", () => {
	// Kills a slug no project has left answering from the cache, or from the
	// memories a page paints first, and a forget that takes other projects too.
	test("drops the slug's cache and memories, and only the slug's", () => {
		const client = new QueryClient();
		client.setQueryData(["console", "project", "hashbrown"], bootstrap);
		client.setQueryData(["console", "keys", "hashbrown", "active"], {
			keys: [],
			total: 0,
		});
		client.setQueryData(["console", "project", "tater-tot"], bootstrap);
		const store = storage();
		store.setItem(
			VERSION_KEY,
			JSON.stringify({ hashbrown: 1, "tater-tot": 1 }),
		);
		const shellMemory = {
			organization: "Pompeii LLC",
			organizationUuid: "o",
			name: "Hashbrown",
			alerts: 1,
		};
		rememberShell(store, "reader", "hashbrown", shellMemory);
		rememberShell(store, "reader", "tater-tot", shellMemory);

		forgetSlug(client, store, "hashbrown");
		expect(shell(client, "hashbrown")).toBeUndefined();
		expect(
			client.getQueryData(["console", "keys", "hashbrown", "active"]),
		).toBeUndefined();
		expect(rememberedVersion(store, "hashbrown")).toBeUndefined();
		expect(readShell(store, "reader", "hashbrown")).toBeUndefined();

		expect(shell(client, "tater-tot")).toEqual(bootstrap);
		expect(rememberedVersion(store, "tater-tot")).toBe(1);
		expect(readShell(store, "reader", "tater-tot")).toEqual(shellMemory);
	});
});

const key = (name: string, revoked?: string): JsonProjectKey => ({
	uuid: `uuid-${name}`,
	project: "p",
	name,
	creation: "2026-09-02T00:00:00Z",
	expiration: "2026-10-02T00:00:00Z",
	...(revoked ? { revoked } : {}),
});

const keyPage = (status: "active" | "revoked", page = 1) => [
	"console",
	"keys",
	"hashbrown",
	status,
	2,
	page,
];
const keys = (client: QueryClient, status: "active" | "revoked", page = 1) =>
	client.getQueryData<Page<KeyRow>>(keyPage(status, page));

describe("keys", () => {
	// Kills a revoke that waits for the API, miscounts the toggle, misses a
	// key on a later page, or whose undo loses a key.
	test("a revoke moves the key at once, and the undo moves it back", () => {
		const client = new QueryClient();
		const first = { rows: [key("a"), key("b")], total: 3, page: 1 };
		const second = { rows: [key("c")], total: 3, page: 2 };
		const revoked = {
			rows: [key("old", "2026-08-04T00:00:00Z")],
			total: 1,
			page: 1,
		};
		client.setQueryData(keyPage("active"), first);
		client.setQueryData(keyPage("active", 2), second);
		client.setQueryData(keyPage("revoked"), revoked);

		const undo = revokeKey(
			client,
			projectKeys("hashbrown"),
			"uuid-c",
			"2026-09-13T00:00:00Z",
		);
		expect(keys(client, "active")).toEqual({ ...first, total: 2 });
		expect(keys(client, "active", 2)).toEqual({ rows: [], total: 2, page: 2 });
		expect(keys(client, "revoked")).toEqual({
			rows: [
				key("c", "2026-09-13T00:00:00Z"),
				key("old", "2026-08-04T00:00:00Z"),
			],
			total: 2,
			page: 1,
		});

		undo();
		expect(keys(client, "active")).toEqual(first);
		expect(keys(client, "active", 2)).toEqual(second);
		expect(keys(client, "revoked")).toEqual(revoked);
	});

	// Kills an undo that puts back a whole list, which brings back a key whose
	// own revoke the API accepted meanwhile.
	test("the undo of one revoke leaves another standing", () => {
		const client = new QueryClient();
		client.setQueryData(keyPage("active"), {
			rows: [key("alpha"), key("bravo")],
			total: 2,
			page: 1,
		});
		client.setQueryData(keyPage("revoked"), { rows: [], total: 0, page: 1 });

		const undoAlpha = revokeKey(
			client,
			projectKeys("hashbrown"),
			"uuid-alpha",
			"2026-09-13T00:00:00Z",
		);
		revokeKey(
			client,
			projectKeys("hashbrown"),
			"uuid-bravo",
			"2026-09-13T00:01:00Z",
		);
		undoAlpha();
		expect(keys(client, "active")).toEqual({
			rows: [key("alpha")],
			total: 1,
			page: 1,
		});
		expect(keys(client, "revoked")).toEqual({
			rows: [key("bravo", "2026-09-13T00:01:00Z")],
			total: 1,
			page: 1,
		});
	});

	// Kills a new key missing from the list until a refetch, or kept with its secret.
	test("a new key leads the active list without its secret", () => {
		const client = new QueryClient();
		client.setQueryData(keyPage("active"), {
			rows: [key("a")],
			total: 1,
			page: 1,
		});
		addKey(client, projectKeys("hashbrown"), {
			uuid: "uuid-new",
			name: "new",
			key: "bencher_run_secret",
			creation: "2026-09-13T00:00:00Z",
			expiration: "2026-12-12T00:00:00Z",
		});
		const page = keys(client, "active");
		expect(page?.total).toBe(2);
		expect(page?.rows.map(({ name }) => name)).toEqual(["new", "a"]);
		expect(JSON.stringify(page)).not.toContain("bencher_run_secret");
	});
});

describe("keysPage", () => {
	// Kills a list read from another path, status, order, or page, a legacy
	// token's secret, which an older server's list returns on every row, kept in
	// the cache, and a revoked row that loses its revoked date.
	test("reads one page of one status, newest first, and keeps no secret", async () => {
		const revokedAt = "2026-01-01T00:00:00Z";
		const reads: string[] = [];
		const token: JsonToken & { token: string } = {
			uuid: "t",
			user: "u",
			name: "ci-2024",
			token: "header.claims.signature",
			creation: "2024-03-03T00:00:00Z",
			expiration: "2027-03-03T00:00:00Z",
		};
		const api: Api = {
			get: async <T>(path: string) => {
				reads.push(path);
				const row = path.includes("revoked=true")
					? { ...token, revoked: revokedAt }
					: token;
				return {
					data: [row] as T,
					headers: new Headers({ "X-Total-Count": "3" }),
				};
			},
			send: async () => {
				throw new Error("no change expected");
			},
		};
		const home = { path: "/v0/users/muriel-bagge/tokens", queryKey: ["t"] };
		const signal = new AbortController().signal;
		const page = await keysPage(api, home, false)(2, 16, signal);
		const revoked = await keysPage(api, home, true)(1, 16, signal);
		expect(reads).toEqual([
			"/v0/users/muriel-bagge/tokens?revoked=false&sort=created&direction=desc&per_page=16&page=2",
			"/v0/users/muriel-bagge/tokens?revoked=true&sort=created&direction=desc&per_page=16&page=1",
		]);
		expect(page.total).toBe(3);
		expect(page.rows.map(({ name }) => name)).toEqual(["ci-2024"]);
		expect(JSON.stringify(page)).not.toContain(token.token);
		expect(revoked.rows.map((row) => row.revoked)).toEqual([revokedAt]);
	});
});

describe("newestHome", () => {
	const listed = (slug: string, bmf_version: 0 | 1, last_report?: number) =>
		({
			uuid: slug,
			name: slug,
			slug,
			organization: "o",
			bmf_version,
			...(last_report === undefined ? {} : { last_report }),
			active_alerts: 0,
			active_changepoints: 0,
		}) as JsonConsoleUserProject;

	// Kills a landing that is not the project with the newest run, or that
	// opens a version 0 project anywhere but its root in the console.
	test("opens the project with the newest run at its root", () => {
		expect(
			newestHome([
				listed("old", 1, 1),
				listed("new", 1, 3),
				listed("mid", 1, 2),
			]),
		).toBe(projectPath("new"));
		expect(newestHome([listed("old", 1, 1), listed("v0", 0, 2)])).toBe(
			projectPath("v0"),
		);
	});

	// Kills a reader whose projects never ran sent nowhere, or to a project the
	// switcher does not list first, and one with none sent to a project.
	test("with no runs is the first by name, and with no project is Organizations", () => {
		expect(newestHome([listed("zest", 1), listed("apple", 1)])).toBe(
			projectPath("apple"),
		);
		expect(newestHome([])).toBe(ORGANIZATIONS_PATH);
	});
});
