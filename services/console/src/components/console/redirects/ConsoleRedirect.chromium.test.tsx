import { render } from "solid-js/web";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import type {
	JsonConsoleOrganization,
	JsonConsoleUser,
	JsonConsoleUserProject,
} from "../../../types/bencher";
import ConsoleRedirect from "./ConsoleRedirect";

const { httpGet, navigate } = vi.hoisted(() => ({
	httpGet: vi.fn(),
	navigate: vi.fn(),
}));

// Each mock names only what this graph imports, so knip still sees the rest unused.
vi.mock("@sentry/astro", () => ({ captureException: vi.fn() }));
vi.mock("../../../util/http", () => ({ httpGet }));
vi.mock("../../../util/auth", () => ({
	authUser: () => ({ uuid: "reader-uuid", slug: "reader", name: "Reader" }),
}));
vi.mock("../../../util/url", () => ({
	useNavigate: () => navigate,
	useSearchParams: () => [
		Object.fromEntries(new URLSearchParams(window.location.search)),
		() => {},
	],
	pathname: () => window.location.pathname,
}));

const acme: JsonConsoleOrganization = {
	uuid: "acme-uuid",
	name: "Acme",
	slug: "acme",
};
const other: JsonConsoleOrganization = {
	uuid: "other-uuid",
	name: "Other",
	slug: "other",
};
const classic: JsonConsoleUserProject = {
	uuid: "classic-uuid",
	name: "Classic",
	slug: "classic",
	organization: acme.uuid,
	bmf_version: 0,
	last_report: 1_000,
	active_alerts: 0,
};

let dispose: (() => void) | undefined;
const home = window.location.pathname;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	window.history.replaceState(null, "", home);
	localStorage.clear();
	vi.clearAllMocks();
});

const open = () => {
	const container = document.createElement("div");
	document.body.append(container);
	const stop = render(() => <ConsoleRedirect />, container);
	dispose = () => {
		stop();
		container.remove();
	};
};

/** Opens `/console` with `search`, the API answering `reader`, and waits for where it goes. */
const redirect = async (
	reader: Pick<JsonConsoleUser, "organizations" | "projects">,
	search = "",
) => {
	window.history.replaceState(null, "", `${home}${search}`);
	httpGet.mockResolvedValue({
		data: { uuid: "reader-uuid", slug: "reader", ...reader },
	});
	open();
	await expect.poll(() => navigate.mock.calls.length).toBe(1);
	expect(httpGet).toHaveBeenCalledTimes(1);
	return navigate.mock.calls[0]?.[0] as string;
};

// Kills a plan dropped on the way, or an account with no project kept from it.
test("a reader with no project and a plan lands on billing", async () => {
	expect(
		await redirect({ organizations: [acme], projects: [] }, "?plan=pro"),
	).toBe("/console/organizations/acme/billing?plan=pro");
});

// Kills a reader with a project sent anywhere but its root in the console.
test("a reader with a project lands on it", async () => {
	expect(
		await redirect(
			{ organizations: [acme], projects: [classic] },
			"?notify_kind=ok&notify_text=Welcome",
		),
	).toBe("/console/projects/classic/");
});

// Kills a remembered organization that keeps a new account from its setup.
test("a reader with no project lands on the setup", async () => {
	localStorage.setItem(
		"BENCHER_ORGANIZATION",
		JSON.stringify({ uuid: acme.uuid, name: acme.name, slug: acme.slug }),
	);
	expect(await redirect({ organizations: [acme, other], projects: [] })).toBe(
		"/console/setup",
	);
});

// Kills a plan that no longer leads to billing.
test("a reader with a plan lands on their organization's billing", async () => {
	expect(
		await redirect({ organizations: [acme], projects: [classic] }, "?plan=pro"),
	).toBe("/console/organizations/acme/billing?plan=pro");
});

// Kills a plan with nothing to buy sent to a page about payment.
test("a reader with any other plan goes on as with none", async () => {
	for (const plan of ["free", "enterprise", "premium"]) {
		expect(
			await redirect({ organizations: [acme], projects: [] }, `?plan=${plan}`),
			plan,
		).toBe("/console/setup");
		dispose?.();
		vi.clearAllMocks();
	}
	expect(
		await redirect(
			{ organizations: [acme], projects: [classic] },
			"?plan=free",
		),
	).toBe("/console/projects/classic/");
});

// Kills several organizations sent to one of them, or to the list's
// shortcut, which costs a second hop.
test("a reader of several organizations with a plan lands on the list", async () => {
	expect(
		await redirect(
			{ organizations: [acme, other], projects: [classic] },
			"?plan=pro",
		),
	).toBe("/console/users/reader/organizations");
});

test("a reader of no organization lands on the setup", async () => {
	expect(await redirect({ organizations: [], projects: [] })).toBe(
		"/console/setup",
	);
});

// Kills a console that does not load with nothing said and no way on, and a
// Retry that goes nowhere.
test("a read that fails says so, and Retry goes on", async () => {
	const said = vi.spyOn(console, "error").mockImplementation(() => {});
	httpGet.mockRejectedValueOnce(new Error("down"));
	open();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("The console did not load");
	expect(navigate).not.toHaveBeenCalled();
	expect(said).toHaveBeenCalled();

	httpGet.mockResolvedValue({
		data: { slug: "reader", organizations: [acme], projects: [classic] },
	});
	await page.getByRole("button", { name: "Retry" }).click();
	await expect
		.poll(() => navigate.mock.calls[0]?.[0])
		.toBe("/console/projects/classic/");
});
