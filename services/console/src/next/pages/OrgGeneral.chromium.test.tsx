import { afterEach, describe, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import type { JsonConsoleUser } from "../../types/bencher";
import { ApiError } from "../api";
import { axeInBothThemes } from "../axe/testing";
import { CLASSIC_ORGANIZATION } from "../memory";
import { organizationQuery } from "../organization/data";
import { BOOTSTRAP, ORGANIZATION, mount } from "../organization/testing";
import { organizationPath } from "../paths";
import { consoleUserQuery } from "../queries";
import { fakeApi } from "../settings/testing";
import OrgGeneral from "./OrgGeneral";

let dispose: (() => void) | undefined;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	vi.restoreAllMocks();
	localStorage.clear();
});

/** General for Pompeii LLC, the API answering each change with the organization changed. */
const open = (
	options: Partial<Parameters<typeof mount>[1]> = {},
	answer: Parameters<typeof fakeApi>[0] = async ({ body }) => ({
		...ORGANIZATION,
		...(body as object),
	}),
	read?: Parameters<typeof fakeApi>[1],
) => {
	const { api, sent } = fakeApi(answer, read);
	const mounted = mount(() => <OrgGeneral />, { api, ...options });
	dispose = mounted.dispose;
	const bootstrap = () =>
		mounted.client.getQueryData<JsonConsoleUser>(
			consoleUserQuery(api, "u").queryKey,
		);
	return { ...mounted, api, sent, bootstrap };
};

/** Pompeii LLC as a user's list names it. */
const ORGANIZATION_ROW = {
	uuid: "o1",
	name: "Pompeii LLC",
	slug: "pompeii-llc",
};

const textbox = (name: string) => page.getByRole("textbox", { name });
const button = (name: string) => page.getByRole("button", { name });

// Kills a rename sent to another organization, or with fields the reader left
// alone, a name change that asks to confirm, and a switcher left on the old name.
test("a Leader renames the organization, and the switcher follows", async () => {
	const { sent, bootstrap } = open();
	await expect.element(textbox("Name")).toHaveValue("Pompeii LLC");
	await expect.element(textbox("Slug")).toHaveValue("pompeii-llc");

	await textbox("Name").fill("Pompeii Inc");
	await button("Save changes").click();

	await expect
		.element(page.getByRole("main").getByRole("status"))
		.toHaveTextContent("Saved");
	expect(sent).toEqual([
		{
			method: "PATCH",
			path: "/v0/organizations/o1",
			body: { name: "Pompeii Inc" },
		},
	]);
	expect(bootstrap()?.organizations[0]?.name).toBe("Pompeii Inc");
	expect(document.querySelector('[role="alertdialog"]')).toBeNull();
});

// Kills another user's cached list, which a server admin read, left on the
// old name.
test("a rename reaches every cached user's list", async () => {
	const { api, client } = open();
	const other = consoleUserQuery(api, "courage").queryKey;
	client.setQueryData(other, {
		uuid: "courage-uuid",
		name: "Courage",
		slug: "courage",
		organizations: [ORGANIZATION_ROW],
		projects: [],
	});
	await expect.element(textbox("Name")).toHaveValue("Pompeii LLC");

	await textbox("Name").fill("Pompeii Inc");
	await button("Save changes").click();

	await expect
		.element(page.getByRole("main").getByRole("status"))
		.toHaveTextContent("Saved");
	expect(client.getQueryData<JsonConsoleUser>(other)?.organizations).toEqual([
		{ ...ORGANIZATION_ROW, name: "Pompeii Inc" },
	]);
});

// Kills a slug change sent before the reader confirms, a Cancel that sends it
// or throws the change away, a page left at the old slug, a switcher that
// keeps it, and the old slug's cache kept.
test("a slug change confirms on save, then moves the page", async () => {
	const { api, client, sent, history, bootstrap } = open();
	await textbox("Slug").fill("pompeii");
	await button("Save changes").click();

	const dialog = page.getByRole("alertdialog", {
		name: "Change the slug to pompeii?",
	});
	await expect
		.element(dialog)
		.toHaveAccessibleDescription(
			"Every existing link to this organization breaks.",
		);
	expect(sent).toEqual([]);

	await dialog.getByRole("button", { name: "Cancel" }).click();
	await expect.element(dialog).not.toBeInTheDocument();
	expect(sent).toEqual([]);
	await expect.element(textbox("Slug")).toHaveValue("pompeii");

	await button("Save changes").click();
	await dialog.getByRole("button", { name: "Change slug" }).click();

	await expect
		.poll(() => history.get())
		.toBe("/organizations/pompeii/settings");
	expect(sent).toEqual([
		{
			method: "PATCH",
			path: "/v0/organizations/o1",
			body: { slug: "pompeii" },
		},
	]);
	await expect.element(textbox("Slug")).toHaveValue("pompeii");
	await expect.element(button("Save changes")).toBeDisabled();
	expect(bootstrap()?.organizations[0]?.slug).toBe("pompeii");
	await expect
		.poll(() =>
			client.getQueryData(organizationQuery(api, "pompeii-llc").queryKey),
		)
		.toBeUndefined();
	expect(
		client.getQueryData(organizationQuery(api, "pompeii").queryKey),
	).toEqual({ ...ORGANIZATION, slug: "pompeii" });
});

// Kills a refused slug change that moves the page anyway, changes the
// switcher's or the classic console's memory before the API agreed, throws
// the reader's draft away, or does not say the slug is taken.
test("a slug the API refuses as taken keeps the page and the draft", async () => {
	const classic = JSON.stringify(ORGANIZATION);
	localStorage.setItem(CLASSIC_ORGANIZATION, classic);
	const { history, bootstrap } = open({}, async () => {
		throw new ApiError(409, "client", '{"message":"Conflict"}');
	});
	await textbox("Slug").fill("taken");
	await button("Save changes").click();
	await page
		.getByRole("alertdialog")
		.getByRole("button", { name: "Change slug" })
		.click();

	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Another organization has this slug");
	expect(history.get()).toBe("/organizations/pompeii-llc/settings");
	expect(bootstrap()?.organizations[0]?.slug).toBe("pompeii-llc");
	expect(localStorage.getItem(CLASSIC_ORGANIZATION)).toBe(classic);
	await expect.element(textbox("Slug")).toHaveValue("taken");
});

// Kills a confirmed slug change that drops the focus to the page once its
// dialog closes under a Save that waits for the API.
test("a slug change confirmed from the button leaves focus on the form", async () => {
	open({}, () => new Promise(() => {}));
	await textbox("Slug").fill("pompeii");
	await button("Save changes").click();
	await page
		.getByRole("alertdialog")
		.getByRole("button", { name: "Change slug" })
		.click();
	await expect
		.element(page.getByRole("heading", { level: 2, name: "Organization" }))
		.toHaveFocus();
});

// Kills a Danger box drawn without its delete, and a delete that skips the
// confirmation.
test("Delete organization in the Danger box opens its confirmation", async () => {
	open();
	const danger = page.getByRole("region", { name: "Danger" });
	await danger.getByRole("button", { name: "Delete organization" }).click();

	await expect
		.element(page.getByRole("alertdialog", { name: "Delete pompeii-llc?" }))
		.toBeVisible();
});

describe("heading for Delete organization", () => {
	/** The reads General sends once the reader hovers Delete, as `bootstrap`'s reader. */
	const hover = async (bootstrap: JsonConsoleUser) => {
		const reads: string[] = [];
		open({ bootstrap }, undefined, (path) => {
			reads.push(path);
			return new Promise<never>(() => {});
		});
		await page
			.getByRole("region", { name: "Danger" })
			.getByRole("button", { name: "Delete organization" })
			.hover();
		return () => reads.filter((path) => path.includes("/projects"));
	};

	// Kills a server admin outside the organization whose confirmation waits,
	// on opening, for the projects it names.
	test("a reader outside the organization starts reading its projects", async () => {
		const projects = await hover({
			...BOOTSTRAP,
			organizations: [BOOTSTRAP.organizations[1]],
			projects: [BOOTSTRAP.projects[2]],
		} as JsonConsoleUser);
		await expect
			.poll(projects)
			.toEqual(["/v0/organizations/pompeii-llc/projects?per_page=255&page=1"]);
	});

	// Kills a member's hover that reads the projects their bootstrap already
	// names.
	test("a member reads no projects", async () => {
		const projects = await hover(BOOTSTRAP);
		// Once the confirmation draws, its code, which the hover asked for, is in.
		await page
			.getByRole("region", { name: "Danger" })
			.getByRole("button", { name: "Delete organization" })
			.click();
		await expect
			.element(page.getByRole("alertdialog", { name: "Delete pompeii-llc?" }))
			.toBeVisible();
		await new Promise((resolve) => setTimeout(resolve, 100));
		expect(projects()).toEqual([]);
	});
});

// Kills a plan read on the page's cold load, which costs every reader a second
// round, one for a reader who may not delete, and a delete started without it.
test("General reads the plan only once a reader who may delete starts a delete", async () => {
	const reads: string[] = [];
	const read = (path: string) => {
		reads.push(path);
		return new Promise<never>(() => {});
	};
	const plan = () => reads.filter((path) => path.endsWith("/usage"));

	open({ allowed: { edit: true, delete: false } }, undefined, read);
	await expect.element(textbox("Name")).toBeVisible();
	expect(document.querySelector('[aria-labelledby="sec-danger"]')).toBeNull();
	expect(plan()).toEqual([]);
	dispose?.();

	open({}, undefined, read);
	const danger = page.getByRole("region", { name: "Danger" });
	await danger.getByRole("button", { name: "Delete organization" }).hover();
	await expect.element(textbox("Name")).toBeVisible();
	expect(plan()).toEqual([]);

	await danger.getByRole("button", { name: "Delete organization" }).click();
	await expect
		.element(page.getByRole("alertdialog", { name: "Delete pompeii-llc?" }))
		.toBeVisible();
	await expect.poll(plan).toEqual(["/v0/organizations/o1/usage"]);
});

// Kills a copy of anything but the organization's UUID.
test("Copy copies the organization's UUID", async () => {
	const copy = vi
		.spyOn(navigator.clipboard, "writeText")
		.mockResolvedValue(undefined);
	open();
	await button("Copy the UUID").click();

	expect(copy).toHaveBeenCalledWith("o1");
	await expect.element(button("Copied the UUID")).toBeVisible();
});

describe("only what the reader can do", () => {
	const shown = () => ({
		form: document.querySelectorAll("input").length,
		save: document.querySelectorAll('button[type="submit"]').length,
		danger: document.querySelectorAll('[aria-labelledby="sec-danger"]').length,
	});

	// Kills a form or a delete drawn for a reader the API would refuse.
	test("a reader who can do neither sees the organization, read only", async () => {
		open({ allowed: { edit: false, delete: false } });
		await expect
			.element(page.getByRole("main").getByText("pompeii-llc", { exact: true }))
			.toBeVisible();
		expect(shown()).toEqual({ form: 0, save: 0, danger: 0 });
	});

	// Kills edit and delete read as one permission.
	test("edit and delete each follow their own permission", async () => {
		open({ allowed: { edit: true, delete: false } });
		await expect.element(textbox("Name")).toBeVisible();
		expect(shown()).toEqual({ form: 2, save: 1, danger: 0 });
		dispose?.();

		open({ allowed: { edit: false, delete: true } });
		await expect
			.element(page.getByRole("button", { name: "Delete organization" }))
			.toBeVisible();
		expect(shown()).toEqual({ form: 0, save: 0, danger: 1 });
	});

	// Kills controls drawn before the API has said what the reader may do.
	test("nothing is drawn until the permissions are known", async () => {
		open({ allowed: null });
		await expect
			.element(page.getByRole("heading", { level: 1, name: "General" }))
			.toBeVisible();
		expect(shown()).toEqual({ form: 0, save: 0, danger: 0 });
	});
});

describe("an organization the API will not show the reader", () => {
	/** General with nothing cached, the API answering `error` to each read `failing` matches and never to the rest. */
	const refusedBy = (
		error: ApiError,
		failing: (path: string) => boolean = () => true,
	) => {
		const reads: string[] = [];
		const { api } = fakeApi(undefined, async (path) => {
			reads.push(path);
			if (failing(path)) {
				throw error;
			}
			return new Promise<never>(() => {});
		});
		const mounted = mount(() => <OrgGeneral />, {
			api,
			path: "/organizations/nowhere-labs/settings",
			organization: null,
			allowed: null,
			bootstrap: null,
		});
		dispose = mounted.dispose;
		return reads;
	};

	// Kills a refusal of the organization drawn as a failure to retry.
	test.each([
		[403, "forbidden", "/v0/organizations/nowhere-labs"],
		[404, "not_found", "/v0/organizations/nowhere-labs"],
	] as const)(
		"a refusal (%i, %s) of %s is not found, with no Retry",
		async (status, kind, refusing) => {
			refusedBy(new ApiError(status, kind, "{}"), (path) => path === refusing);
			await expect
				.element(page.getByRole("main").getByText("Organization not found"))
				.toBeVisible();
			expect(page.getByRole("alert").query()).toBeNull();
			expect(page.getByRole("button", { name: "Retry" }).query()).toBeNull();
		},
	);

	// Kills every failure drawn as not found, which would leave a reader with
	// no way back from a passing outage.
	test("a server failure says General did not load, and retries", async () => {
		const reads = refusedBy(new ApiError(500, "server", "{}"));
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("General did not load");
		expect(page.getByText("Organization not found").query()).toBeNull();
		const before = reads.length;
		await button("Retry").click();
		await expect.poll(() => reads.length).toBeGreaterThan(before);
	});
});

// Kills a page that waits for the API to paint an organization the reader's
// bootstrap already holds, by slug or by UUID.
test("an organization the reader has seen paints at once", async () => {
	open({ organization: null });
	await expect.element(textbox("Name")).toHaveValue("Pompeii LLC");
	dispose?.();

	open({ organization: null, path: "/organizations/o1/settings" });
	await expect.element(textbox("Slug")).toHaveValue("pompeii-llc");
});

describe("the sections", () => {
	const nav = (name: string) =>
		page.getByRole("navigation", { name, exact: true });

	// Kills a rail that drops a section, marks the wrong one current, or sends
	// Members or Billing anywhere but their pages here.
	test("a wide screen has the rail, with General current", async () => {
		await page.viewport(1280, 800);
		open();
		const rail = nav("Organization settings");
		await expect.element(rail).toBeVisible();
		expect(nav("Organization settings sections").query()).toBeNull();
		await expect
			.element(rail.getByRole("link", { name: "General" }))
			.toHaveAttribute("aria-current", "page");
		await expect
			.element(rail.getByRole("link", { name: "General" }))
			.toHaveAttribute("href", organizationPath("pompeii-llc"));
		await expect
			.element(rail.getByRole("link", { name: "Members" }))
			.toHaveAttribute("href", "/console/organizations/pompeii-llc/members");
		await expect
			.element(rail.getByRole("link", { name: "Billing" }))
			.toHaveAttribute("href", "/console/organizations/pompeii-llc/billing");
	});

	// Kills a phone that keeps the rail, or whose sections are too small to tap.
	test("a phone has the segmented control, each section 44 px tall", async () => {
		await page.viewport(414, 896);
		open();
		const segmented = nav("Organization settings sections");
		await expect.element(segmented).toBeVisible();
		expect(nav("Organization settings").query()).toBeNull();
		for (const link of segmented.getByRole("link").elements()) {
			expect(link.getBoundingClientRect().height).toBeGreaterThanOrEqual(44);
		}
		await expect
			.element(segmented.getByRole("link", { name: "General" }))
			.toHaveAttribute("aria-current", "page");
	});
});

// Kills a confirmation of General that fails axe in either theme.
for (const [name, opens] of [
	[
		"slug",
		async () => {
			await textbox("Slug").fill("pompeii-axe");
			await button("Save changes").click();
		},
	],
	["delete", () => button("Delete organization").click()],
] as const) {
	test(`the ${name} confirmation passes axe in both themes`, async () => {
		await axeInBothThemes(async () => {
			open();
			await expect.element(textbox("Name")).toHaveValue("Pompeii LLC");
			await opens();
			await expect.element(page.getByRole("alertdialog")).toBeVisible();
			return () => {
				dispose?.();
				dispose = undefined;
			};
		});
	});
}
