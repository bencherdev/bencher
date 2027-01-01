import { QueryClient } from "@tanstack/solid-query";
import { afterEach, expect, test } from "vitest";
import { page } from "vitest/browser";
import type { JsonConsoleUser } from "../../types/bencher";
import { ApiError } from "../api";
import { FlushContext } from "../flush";
import {
	CLASSIC_ORGANIZATION,
	VERSION_KEY,
	rememberedVersion,
} from "../memory";
import { consoleUserQuery } from "../queries";
import { fakeApi } from "../settings/testing";
import { moment } from "../ui/testing";
import { organizationQuery } from "./data";
import DeleteOrganization from "./DeleteOrganization";
import { BOOTSTRAP, ORGANIZATION, mount } from "./testing";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	localStorage.clear();
});

const open = (
	answer?: Parameters<typeof fakeApi>[0],
	flush?: () => Promise<void>,
	read?: Parameters<typeof fakeApi>[1],
) => {
	const { api, sent } = fakeApi(answer, read);
	const left: string[] = [];
	const mounted = mount(
		() => (
			<FlushContext.Provider value={flush ?? (async () => {})}>
				<DeleteOrganization
					organization={ORGANIZATION}
					onDismiss={() => {}}
					leave={(href) => left.push(href)}
				/>
			</FlushContext.Provider>
		),
		{ api },
	);
	dispose = mounted.dispose;
	const dialog = page.getByRole("alertdialog", { name: "Delete pompeii-llc?" });
	return {
		api,
		client: mounted.client,
		sent,
		left,
		dialog,
		typed: dialog.getByRole("textbox", { name: "Type pompeii-llc to confirm" }),
		confirm: dialog.getByRole("button", { name: "Delete organization" }),
	};
};

// Kills a confirmation that names another organization's projects, or none.
test("the confirmation names the projects that go with the organization", async () => {
	const { dialog } = open();
	await expect
		.element(dialog)
		.toHaveAccessibleDescription("Gizmo and Windmill go with it.");
});

// Kills a gate that takes a prefix or another word, or compares with the name
// instead of the slug, or one that refuses the slug a touch keyboard
// capitalized or padded; a delete sent to the wrong organization; a
// reader left on a page for an organization that is gone; the organization,
// its projects, or the classic console's memory of it kept; and another
// organization's project forgotten with it.
test("Delete organization stays off until the slug is typed, then deletes and leaves", async () => {
	localStorage.setItem(
		VERSION_KEY,
		JSON.stringify({ gizmo: 1, windmill: 1, cathode: 1 }),
	);
	localStorage.setItem(CLASSIC_ORGANIZATION, JSON.stringify(ORGANIZATION));
	const { api, client, sent, left, typed, confirm } = open();
	client.setQueryData(["console", "project", "gizmo"], {});
	client.setQueryData(["console", "project", "cathode"], {});
	await expect.element(typed).toHaveFocus();
	for (const text of ["", "pompeii-l", "pompeii-llcx", "Pompeii LLC"]) {
		await typed.fill(text);
		await expect.element(confirm).toBeDisabled();
	}
	await typed.fill(" Pompeii-LLC ");
	await expect.element(confirm).toBeEnabled();

	await confirm.click();
	await expect
		.poll(() => left)
		.toEqual(["/console/users/muriel-bagge/organizations"]);
	expect(sent).toEqual([
		{ method: "DELETE", path: "/v0/organizations/o1", body: undefined },
	]);
	expect(
		client.getQueryData<JsonConsoleUser>(consoleUserQuery(api, "u").queryKey),
	).toEqual({
		...BOOTSTRAP,
		organizations: [BOOTSTRAP.organizations[1]],
		projects: [BOOTSTRAP.projects[2]],
	});
	expect(
		client.getQueryData(organizationQuery(api, "pompeii-llc").queryKey),
	).toBeUndefined();
	expect(client.getQueryData(["console", "project", "gizmo"])).toBeUndefined();
	expect(client.getQueryData(["console", "project", "cathode"])).toEqual({});
	expect(rememberedVersion(localStorage, "gizmo")).toBeUndefined();
	expect(rememberedVersion(localStorage, "windmill")).toBeUndefined();
	expect(rememberedVersion(localStorage, "cathode")).toBe(1);
	expect(localStorage.getItem(CLASSIC_ORGANIZATION)).toBeNull();
});

/** The reader's bootstrap without Pompeii LLC, as a server admin's who is not its member. */
const OUTSIDER = {
	...BOOTSTRAP,
	organizations: [BOOTSTRAP.organizations[1]],
	projects: [BOOTSTRAP.projects[2]],
} as JsonConsoleUser;

/** Delete for Pompeii LLC, by default opened by a server admin who is not its member. */
const openAsAdmin = (
	cached: [unknown[], unknown][],
	read?: Parameters<typeof fakeApi>[1],
	bootstrap: JsonConsoleUser = OUTSIDER,
	client?: QueryClient,
) => {
	const { api, sent } = fakeApi(undefined, read);
	const left: string[] = [];
	const mounted = mount(
		() => (
			<DeleteOrganization
				organization={ORGANIZATION}
				onDismiss={() => {}}
				leave={(href) => left.push(href)}
			/>
		),
		{ api, bootstrap, cached, client },
	);
	dispose = mounted.dispose;
	const dialog = page.getByRole("alertdialog", { name: "Delete pompeii-llc?" });
	return { client: mounted.client, sent, left, dialog };
};

// Kills a server admin's confirmation that names none of another user's
// organization's projects, and those projects' cache and remembered versions
// kept once it is gone.
test("a server admin's delete names and forgets the projects another user's cached list holds", async () => {
	localStorage.setItem(VERSION_KEY, JSON.stringify({ gizmo: 1, cathode: 1 }));
	const { client, left, dialog } = openAsAdmin([
		[["console", "user", "courage"], { ...BOOTSTRAP, uuid: "courage-uuid" }],
		[["console", "project", "gizmo"], {}],
	]);
	await expect
		.element(dialog)
		.toHaveAccessibleDescription("Gizmo and Windmill go with it.");

	await dialog
		.getByRole("textbox", { name: "Type pompeii-llc to confirm" })
		.fill("pompeii-llc");
	await dialog.getByRole("button", { name: "Delete organization" }).click();

	await expect.poll(() => left.length).toBe(1);
	expect(client.getQueryData(["console", "project", "gizmo"])).toBeUndefined();
	expect(rememberedVersion(localStorage, "gizmo")).toBeUndefined();
	expect(rememberedVersion(localStorage, "cathode")).toBe(1);
});

// Kills a server admin's confirmation, for an organization no cached list
// holds, that names none of its projects rather than read the organization's
// own list.
test("with no cached list holding it, the organization's own list names its projects", async () => {
	const asked: string[] = [];
	const { dialog } = openAsAdmin([], (path) => {
		asked.push(path);
		// The plan never answers, as in every other test here.
		return path.includes("/projects?")
			? Promise.resolve({
					data: [{ ...ORGANIZATION, uuid: "p1", name: "Gizmo", slug: "gizmo" }],
					headers: new Headers({ "X-Total-Count": "1" }),
				} as never)
			: new Promise(() => {});
	});
	await expect
		.element(dialog)
		.toHaveAccessibleDescription("Gizmo goes with it.");
	expect(asked.filter((path) => path.includes("/projects"))).toEqual([
		"/v0/organizations/pompeii-llc/projects?per_page=255&page=1",
	]);
});

// Kills a delete, for an organization no cached list holds, that stops with
// its button held when the organization's own list cannot be read.
test("a delete goes on when the organization's own list cannot be read", async () => {
	const { sent, left, dialog } = openAsAdmin([], (path) =>
		path.includes("/projects?")
			? Promise.reject(new ApiError(500, "server", "{}"))
			: new Promise(() => {}),
	);
	await dialog
		.getByRole("textbox", { name: "Type pompeii-llc to confirm" })
		.fill("pompeii-llc");
	await dialog.getByRole("button", { name: "Delete organization" }).click();

	await expect.poll(() => left.length).toBe(1);
	expect(sent).toEqual([
		{ method: "DELETE", path: "/v0/organizations/o1", body: undefined },
	]);
});

// Kills a delete that forgets only the projects a stale list of the
// organization's held, not the newer answer its own read is waiting on, and
// one that leaves twice.
test("a delete waits for a stale list's newer answer before it forgets its projects", async () => {
	localStorage.setItem(VERSION_KEY, JSON.stringify({ gizmo: 1, windmill: 1 }));
	const row = (uuid: string, name: string, slug: string) => ({
		...ORGANIZATION,
		uuid,
		name,
		slug,
	});
	let answer: () => void = () => {};
	const { left, dialog } = openAsAdmin(
		// Every answer goes stale at once, as a list kept from an earlier visit has.
		[
			[
				["organization", "pompeii-llc", "projects"],
				[row("p1", "Gizmo", "gizmo")],
			],
		],
		(path) =>
			path.includes("/projects?")
				? new Promise((resolve) => {
						answer = () =>
							resolve({
								data: [
									row("p1", "Gizmo", "gizmo"),
									row("p2", "Windmill", "windmill"),
								],
								headers: new Headers(),
							} as never);
					})
				: new Promise(() => {}),
		OUTSIDER,
		new QueryClient({ defaultOptions: { queries: { retry: false } } }),
	);
	await dialog
		.getByRole("textbox", { name: "Type pompeii-llc to confirm" })
		.fill("pompeii-llc");
	await dialog.getByRole("button", { name: "Delete organization" }).click();
	answer();

	await expect.poll(() => left.length).toBe(1);
	await moment();
	expect(left).toHaveLength(1);
	expect(rememberedVersion(localStorage, "windmill")).toBeUndefined();
	expect(rememberedVersion(localStorage, "gizmo")).toBeUndefined();
});

// Kills a project named once for each cached list that holds it.
test("a project two cached lists hold is named once", async () => {
	const { dialog } = openAsAdmin(
		[[["console", "user", "courage"], { ...BOOTSTRAP, uuid: "courage-uuid" }]],
		undefined,
		BOOTSTRAP,
	);
	await expect
		.element(dialog)
		.toHaveAccessibleDescription("Gizmo and Windmill go with it.");
});

// Kills a delete that, once the cache no longer holds the organization, reads
// the projects of the organization it is deleting, which the API no longer
// has, and a confirmation that drops their names while it leaves.
test("a delete reads no projects and keeps its names while it leaves", async () => {
	const asked: string[] = [];
	const { sent, dialog, typed, confirm } = open(
		undefined,
		// The browser's store never finishes, so the dialog stays as it leaves.
		() => new Promise(() => {}),
		(path) => {
			asked.push(path);
			return new Promise(() => {});
		},
	);
	await typed.fill("pompeii-llc");
	await confirm.click();

	await expect.poll(() => sent.length).toBe(1);
	await new Promise((resolve) => setTimeout(resolve, 100));
	expect(asked.filter((path) => path.includes("/projects"))).toEqual([]);
	await expect
		.element(dialog)
		.toHaveAccessibleDescription("Gizmo and Windmill go with it.");
});

// Kills a delete, for an organization no cached list holds, that forgets
// none of its projects when their list has not answered yet, and one that
// leaves twice.
test("a delete waits for the organization's own list before it forgets its projects", async () => {
	localStorage.setItem(VERSION_KEY, JSON.stringify({ gizmo: 1, cathode: 1 }));
	let answer: () => void = () => {};
	const { client, left, dialog } = openAsAdmin(
		[[["console", "project", "gizmo"], {}]],
		(path) =>
			path.includes("/projects?")
				? new Promise((resolve) => {
						answer = () =>
							resolve({
								data: [
									{ ...ORGANIZATION, uuid: "p1", name: "Gizmo", slug: "gizmo" },
								],
								headers: new Headers(),
							} as never);
					})
				: new Promise(() => {}),
	);
	await dialog
		.getByRole("textbox", { name: "Type pompeii-llc to confirm" })
		.fill("pompeii-llc");
	await dialog.getByRole("button", { name: "Delete organization" }).click();
	answer();

	await expect.poll(() => left.length).toBe(1);
	await moment();
	expect(left).toHaveLength(1);
	expect(client.getQueryData(["console", "project", "gizmo"])).toBeUndefined();
	expect(rememberedVersion(localStorage, "gizmo")).toBeUndefined();
	expect(rememberedVersion(localStorage, "cathode")).toBe(1);
});

// Kills another user's cached list, which a server admin read, that keeps the
// organization, whose row would lead to a page that is gone.
test("a delete drops the organization from every cached user's list", async () => {
	const { api, client, typed, confirm, left } = open();
	const other = consoleUserQuery(api, "courage").queryKey;
	client.setQueryData<JsonConsoleUser>(other, {
		...BOOTSTRAP,
		uuid: "courage-uuid",
		slug: "courage",
		organizations: [BOOTSTRAP.organizations[0]],
		projects: [BOOTSTRAP.projects[0]],
	} as JsonConsoleUser);
	await typed.fill("pompeii-llc");
	await confirm.click();

	await expect.poll(() => left.length).toBe(1);
	const kept = client.getQueryData<JsonConsoleUser>(other);
	expect(kept?.organizations).toEqual([]);
	expect(kept?.projects).toEqual([]);
});

// Kills a refused delete that leaves anyway, says nothing, or forgets the
// organization, its projects, or the classic console's memory of it before
// the API agreed.
test("a refused delete says why and keeps everything", async () => {
	const versions = JSON.stringify({ gizmo: 1, windmill: 1, cathode: 1 });
	localStorage.setItem(VERSION_KEY, versions);
	localStorage.setItem(CLASSIC_ORGANIZATION, JSON.stringify(ORGANIZATION));
	const { api, client, left, typed, confirm } = open(async () => {
		throw new ApiError(403, "forbidden", '{"message":"Not a Leader"}');
	});
	client.setQueryData(["console", "project", "gizmo"], {});
	await typed.fill("pompeii-llc");
	await confirm.click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher did not delete the organization: Not a Leader");
	expect(left).toEqual([]);
	expect(
		client.getQueryData<JsonConsoleUser>(consoleUserQuery(api, "u").queryKey),
	).toEqual(BOOTSTRAP);
	expect(
		client.getQueryData(organizationQuery(api, "pompeii-llc").queryKey),
	).toEqual(ORGANIZATION);
	expect(client.getQueryData(["console", "project", "gizmo"])).toEqual({});
	expect(localStorage.getItem(VERSION_KEY)).toBe(versions);
	expect(localStorage.getItem(CLASSIC_ORGANIZATION)).toBe(
		JSON.stringify(ORGANIZATION),
	);
});

/** A plan read that answers with a plan at `level` in `status`, as the API's usage does. */
const planned = (level: string, status: string) => async () =>
	({
		data: { kind: "cloud_metered", plan: { level, status } },
		headers: new Headers(),
	}) as never;

const contact = () =>
	page.getByRole("alertdialog").getByRole("link", { name: "Contact us" });

// Kills a delete offered for an organization whose Enterprise plan is live,
// which the API refuses, a contact link in its place that is not the
// Calendly link, and a Pro organization that loses its delete to it.
test("a live Enterprise plan offers Contact us in place of the delete", async () => {
	const enterprise = open(
		undefined,
		undefined,
		planned("enterprise", "active"),
	);
	await expect
		.element(contact())
		.toHaveAttribute("href", "https://calendly.com/bencher/demo");
	expect(enterprise.confirm.query()).toBeNull();
	dispose?.();

	const pro = open(undefined, undefined, planned("pro", "active"));
	await pro.typed.fill("pompeii-llc");
	await expect.element(pro.confirm).toBeEnabled();
	expect(contact().query()).toBeNull();
});

// Kills a refusal for an Enterprise plan, sent before the plan read answers,
// that says nothing or not the API's reason.
test("a delete the API refuses for its Enterprise plan shows the API's message", async () => {
	const message =
		"An organization with an Enterprise plan cannot be deleted while its contract runs. To end it, book a call at https://calendly.com/bencher/demo";
	const { left, typed, confirm } = open(async () => {
		throw new ApiError(403, "forbidden", JSON.stringify({ message }));
	});
	await typed.fill("pompeii-llc");
	await confirm.click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent(`Bencher did not delete the organization: ${message}`);
	expect(left).toEqual([]);
});

// Kills a confirm that sends the delete again while the first is in flight.
test("a second press while the delete is in flight sends nothing more", async () => {
	let answer = () => {};
	const { sent, typed, confirm } = open(
		() =>
			new Promise((resolve) => {
				answer = () => resolve(undefined);
			}),
	);
	await typed.fill("pompeii-llc");
	await confirm.click();
	await expect.element(confirm).toBeDisabled();
	(confirm.element() as HTMLButtonElement).click();
	expect(sent).toHaveLength(1);
	answer();
});

// Kills a delete from a page reached by UUID, as the switcher links it, that
// keeps the organization cached under the UUID.
test("a page reached by UUID forgets the organization under its UUID", async () => {
	const { api, sent } = fakeApi();
	const left: string[] = [];
	const mounted = mount(
		() => (
			<FlushContext.Provider value={async () => {}}>
				<DeleteOrganization
					organization={ORGANIZATION}
					onDismiss={() => {}}
					leave={(href) => left.push(href)}
				/>
			</FlushContext.Provider>
		),
		{ api, path: "/organizations/o1/settings" },
	);
	dispose = mounted.dispose;
	expect(
		mounted.client.getQueryData(organizationQuery(api, "o1").queryKey),
	).toEqual(ORGANIZATION);
	const dialog = page.getByRole("alertdialog", { name: "Delete pompeii-llc?" });
	await dialog
		.getByRole("textbox", { name: "Type pompeii-llc to confirm" })
		.fill("pompeii-llc");
	await dialog.getByRole("button", { name: "Delete organization" }).click();

	await expect
		.poll(() => left)
		.toEqual(["/console/users/muriel-bagge/organizations"]);
	expect(sent).toHaveLength(1);
	expect(
		mounted.client.getQueryData(organizationQuery(api, "o1").queryKey),
	).toBeUndefined();
});

// Kills a delete that leaves before the cache has written the organization's
// removal, so the browser's store keeps it.
test("Delete leaves once the cache has written the removal", async () => {
	const held: { kept: number; write: () => void }[] = [];
	let read = () => 0;
	const { api, client, left, typed, confirm } = open(
		undefined,
		() =>
			new Promise<void>((write) => {
				held.push({ kept: read(), write });
			}),
	);
	read = () =>
		client.getQueryData<JsonConsoleUser>(consoleUserQuery(api, "u").queryKey)
			?.organizations.length ?? 0;
	await typed.fill("pompeii-llc");
	await confirm.click();

	await expect.poll(() => held.length).toBe(1);
	expect(held[0]?.kept).toBe(1);
	await new Promise((resolve) => setTimeout(resolve, 100));
	expect(left).toEqual([]);
	held[0]?.write();
	await expect
		.poll(() => left)
		.toEqual(["/console/users/muriel-bagge/organizations"]);
});
