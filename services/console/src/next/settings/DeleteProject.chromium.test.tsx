import { afterEach, expect, test } from "vitest";
import { page } from "vitest/browser";
import type {
	JsonConsoleUser,
	JsonConsoleUserProject,
} from "../../types/bencher";
import { ApiError } from "../api";
import { FlushContext } from "../flush";
import { VERSION_KEY, rememberedVersion } from "../memory";
import { projectPath } from "../paths";
import { READER_KEY } from "../reader";
import { moment } from "../ui/testing";
import DeleteProject from "./DeleteProject";
import { PROJECT, READER, fakeApi, mount } from "./testing";

/** The reader's projects once the last is gone. */
const NO_PROJECTS = {
	uuid: "u",
	organizations: [],
	projects: [],
} as unknown as JsonConsoleUser;
const ORGANIZATIONS = "/console/users/muriel-bagge/organizations";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	localStorage.clear();
});

const open = (answer?: Parameters<typeof fakeApi>[0]) => {
	const { api, sent } = fakeApi(answer);
	const left: string[] = [];
	const mounted = mount(
		() => (
			<DeleteProject
				project={PROJECT}
				onDismiss={() => {}}
				leave={(href) => left.push(href)}
			/>
		),
		{ api, cached: [[["console", "user", "u"], NO_PROJECTS]] },
	);
	dispose = mounted.dispose;
	const dialog = page.getByRole("alertdialog", { name: "Delete hashbrown?" });
	return {
		client: mounted.client,
		sent,
		left,
		typed: dialog.getByRole("textbox", { name: "Type hashbrown to confirm" }),
		confirm: dialog.getByRole("button", { name: "Delete project" }),
	};
};

// Kills a gate that takes a prefix or another word, or one that refuses the
// slug a touch keyboard capitalized or padded; a delete sent to the wrong
// project; a reader left on a page for a project that is gone; and its cache
// and memories kept.
test("Delete project stays off until the slug is typed, then deletes and leaves", async () => {
	localStorage.setItem(VERSION_KEY, JSON.stringify({ hashbrown: 1 }));
	const { client, sent, left, typed, confirm } = open();
	await expect.element(typed).toHaveFocus();
	for (const text of ["", "hashbro", "hashbrownx"]) {
		await typed.fill(text);
		await expect.element(confirm).toBeDisabled();
	}
	await typed.fill(" Hashbrown ");
	await expect.element(confirm).toBeEnabled();

	await confirm.click();
	await expect.poll(() => left).toEqual([ORGANIZATIONS]);
	expect(sent).toEqual([
		{ method: "DELETE", path: "/v0/projects/hashbrown", body: undefined },
	]);
	// What the reader had of the project goes with it.
	expect(
		client.getQueryData(["console", "project", "hashbrown"]),
	).toBeUndefined();
	expect(rememberedVersion(localStorage, "hashbrown")).toBeUndefined();
});

// Kills a refused delete that leaves anyway or says nothing.
test("a refused delete says why and stays", async () => {
	const { left, typed, confirm } = open(async () => {
		throw new ApiError(403, "forbidden", '{"message":"Not a Maintainer"}');
	});
	await typed.fill("hashbrown");
	await confirm.click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher did not delete the project: Not a Maintainer");
	expect(left).toEqual([]);
});

// Kills a delete that leaves before the cache has written the project's
// removal, so the browser's store keeps it, a write made before the removal,
// and a delete that leaves twice.
test("Delete leaves once the cache has written the project's removal", async () => {
	const { api } = fakeApi();
	const left: string[] = [];
	const held: { kept: number; write: () => void }[] = [];
	const mounted = mount(
		() => (
			<FlushContext.Provider
				value={() =>
					new Promise<void>((write) => {
						const kept = mounted.client.getQueryCache().findAll({
							queryKey: ["console", "project", "hashbrown"],
						}).length;
						held.push({ kept, write });
					})
				}
			>
				<DeleteProject
					project={PROJECT}
					onDismiss={() => {}}
					leave={(href) => left.push(href)}
				/>
			</FlushContext.Provider>
		),
		{ api, cached: [[["console", "user", "u"], NO_PROJECTS]] },
	);
	dispose = mounted.dispose;
	const dialog = page.getByRole("alertdialog", { name: "Delete hashbrown?" });
	await dialog
		.getByRole("textbox", { name: "Type hashbrown to confirm" })
		.fill("hashbrown");
	await dialog.getByRole("button", { name: "Delete project" }).click();

	await expect.poll(() => held.length).toBe(1);
	expect(held[0]?.kept).toBe(0);
	await moment();
	expect(left).toEqual([]);
	held[0]?.write();
	await expect.poll(() => left).toEqual([ORGANIZATIONS]);
	await moment();
	expect(left).toHaveLength(1);
});

/** Delete hashbrown, with what the cache already holds, by query key. */
const deleteWith = async (cached: [unknown[], unknown][] = []) => {
	const { api } = fakeApi();
	const left: string[] = [];
	const mounted = mount(
		() => (
			<DeleteProject
				project={PROJECT}
				onDismiss={() => {}}
				leave={(href) => left.push(href)}
			/>
		),
		{ api, cached },
	);
	dispose = mounted.dispose;
	const dialog = page.getByRole("alertdialog", { name: "Delete hashbrown?" });
	await dialog
		.getByRole("textbox", { name: "Type hashbrown to confirm" })
		.fill("hashbrown");
	await dialog.getByRole("button", { name: "Delete project" }).click();
	return { left, client: mounted.client };
};

const listed = (slug: string, last_report: number) =>
	({
		uuid: slug,
		name: slug,
		slug,
		organization: "org-uuid",
		bmf_version: 1,
		last_report,
		active_alerts: 0,
		active_changepoints: 0,
	}) as JsonConsoleUserProject;

// Kills a delete that lands anywhere but the main project the browser remembers.
test("Delete lands on the main project the browser remembers", async () => {
	localStorage.setItem(READER_KEY, JSON.stringify(READER));
	localStorage.setItem(VERSION_KEY, JSON.stringify({ gizmo: 1, hashbrown: 1 }));
	const { left } = await deleteWith();
	await expect.poll(() => left).toEqual([projectPath("gizmo")]);
});

// Kills a delete that lands on the project it deleted, which the reader's
// cached projects still listed, or keeps it listed for the switcher.
test("Delete with nothing remembered lands on the newest project left", async () => {
	const cached = {
		uuid: "u",
		organizations: [],
		projects: [listed("hashbrown", 2), listed("gizmo", 1)],
	} as unknown as JsonConsoleUser;
	const { left, client } = await deleteWith([
		[["console", "user", "u"], cached],
	]);
	await expect.poll(() => left).toEqual([projectPath("gizmo")]);
	expect(
		client
			.getQueryData<JsonConsoleUser>(["console", "user", "u"])
			?.projects.map(({ slug }) => slug),
	).toEqual(["gizmo"]);
});

// Kills a delete of the reader's last project that lands on the shortcut,
// which the app's router does not draw, or on another user's Organizations.
test("Delete of the last project lands on the reader's Organizations", async () => {
	const cached = {
		uuid: "u",
		organizations: [],
		projects: [listed("hashbrown", 1)],
	} as unknown as JsonConsoleUser;
	const { left } = await deleteWith([[["console", "user", "u"], cached]]);
	await expect.poll(() => left).toEqual([ORGANIZATIONS]);
});

// Kills another user's cached list, which a server admin read, that keeps
// the project, so its Organizations row counts it.
test("Delete drops the project from every cached user's list", async () => {
	const holding = (uuid: string) =>
		({
			uuid,
			organizations: [],
			projects: [listed("hashbrown", 2), listed("gizmo", 1)],
		}) as unknown as JsonConsoleUser;
	const { left, client } = await deleteWith([
		[["console", "user", "u"], holding("u")],
		[["console", "user", "courage"], holding("courage-uuid")],
	]);
	await expect.poll(() => left.length).toBe(1);
	expect(
		client
			.getQueryData<JsonConsoleUser>(["console", "user", "courage"])
			?.projects.map(({ slug }) => slug),
	).toEqual(["gizmo"]);
});
