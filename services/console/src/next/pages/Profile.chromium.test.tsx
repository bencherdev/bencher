import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import { MemoryRouter, Route, createMemoryHistory } from "@solidjs/router";
import { QueryClient, QueryClientProvider } from "@tanstack/solid-query";
import { Suspense } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, test } from "vitest";
import { page } from "vitest/browser";
import type { JsonLinkedAccount, JsonUser } from "../../types/bencher";
import type { Reader, ReaderOf } from "../reader";
import { AccountContext } from "../account/context";
import { type Api, ApiError, type Method, createApi } from "../api";
import { axeInBothThemes } from "../axe/testing";
import Profile from "./Profile";

const USER: JsonUser = {
	uuid: "user-uuid",
	name: "Muriel Bagge",
	slug: "muriel-bagge",
	email: "muriel@nowhere.example",
	admin: false,
	locked: false,
};

const READER: Reader = { uuid: USER.uuid, slug: USER.slug, name: USER.name };
/** A server admin, who can edit other users. */
const ADMIN: Reader = {
	uuid: "admin-uuid",
	name: "Admin Bagge",
	slug: "admin-bagge",
	admin: true,
};

interface Sent {
	method: Method;
	path: string;
	body: unknown;
}

/** The user API with `tokens` unrevoked legacy tokens, answering each change with `answer`. */
const userApi = (
	tokens: number,
	answer: (sent: Sent) => Promise<JsonUser> = async (sent) => ({
		...USER,
		...(sent.body as object),
	}),
) => {
	const sent: Sent[] = [];
	let user = USER;
	const api: Api = {
		get: async <T,>(path: string) =>
			path.endsWith("/tokens?per_page=1")
				? {
						data: [] as T,
						headers: new Headers({ "X-Total-Count": String(tokens) }),
					}
				: { data: user as T, headers: new Headers() },
		send: async <T,>(method: Method, path: string, body?: unknown) => {
			const change = { method, path, body };
			sent.push(change);
			user = await answer(change);
			return { data: user as T, headers: new Headers() };
		},
	};
	return { api, sent };
};

let dispose: (() => void) | undefined;
/** The users the console kept as the reader's own, and how often it signed out. */
let kept: ReaderOf[] = [];
let signedOut = 0;

afterEach(() => {
	dispose?.();
	dispose = undefined;
	kept = [];
	signedOut = 0;
	document.body.replaceChildren();
});

const mount = (
	api: Api,
	{
		reader = READER,
		user = USER.slug,
		cloud = true,
	}: { reader?: Reader; user?: string; cloud?: boolean } = {},
) => {
	const history = createMemoryHistory();
	history.set({ value: `/users/${user}/settings`, replace: true });
	const root = document.createElement("div");
	root.id = "console";
	root.className = "console";
	if (cloud) {
		root.dataset.cloud = "";
	}
	document.body.append(root);
	const client = new QueryClient({
		defaultOptions: { queries: { retry: false } },
	});
	const stop = render(
		() => (
			<QueryClientProvider client={client}>
				<AccountContext.Provider
					value={{
						api,
						reader: () => reader,
						keepUser: (user) => kept.push(user),
						signOut: () => {
							signedOut += 1;
						},
					}}
				>
					<MemoryRouter history={history}>
						<Route
							path="/users/:user/settings"
							component={() => (
								<Suspense fallback={<p>Suspended</p>}>
									<Profile />
								</Suspense>
							)}
						/>
					</MemoryRouter>
				</AccountContext.Provider>
			</QueryClientProvider>
		),
		root,
	);
	dispose = () => {
		stop();
		root.remove();
	};
	return { client, history };
};

const textbox = (name: string) => page.getByRole("textbox", { name });
const save = () => page.getByRole("button", { name: "Save changes" });
const legacyLink = () => page.getByRole("link", { name: /legacy token/ });

// Kills account sections cut off a 320 px phone, and sections that stack
// where they fit on one row, a server admin's five included.
test.each([
	[320, 2, READER],
	[390, 1, READER],
	[320, 3, ADMIN],
	[390, 3, ADMIN],
])("at %i px the sections fit, on %i rows", async (width, rows, reader) => {
	await page.viewport(width, 844);
	mount(userApi(0).api, { reader });
	const sections = page.getByRole("navigation", { name: "Account sections" });
	await expect.element(sections).toBeVisible();

	const box = sections.element() as HTMLElement;
	expect(box.scrollWidth).toBeLessThanOrEqual(box.clientWidth);
	const tops = new Set(
		[...box.querySelectorAll("a")].map((link) =>
			Math.round(link.getBoundingClientRect().top),
		),
	);
	expect(tops.size).toBe(rows);
});

describe("the form", () => {
	// Kills a save sent anywhere but the user's update with only what changed,
	// a form left dirty after the API accepts, and a Saved that never shows.
	test("saves what changed through the user API and says so", async () => {
		const { api, sent } = userApi(0);
		mount(api);

		await expect.element(save()).toBeDisabled();
		await textbox("Name").fill("Muriel Courage");
		await save().click();

		await expect.element(page.getByRole("status")).toHaveTextContent("Saved");
		expect(sent).toEqual([
			{
				method: "PATCH",
				path: `/v0/users/${USER.uuid}`,
				body: { name: "Muriel Courage" },
			},
		]);
		await expect.element(save()).toBeDisabled();
		await expect.element(textbox("Name")).toHaveValue("Muriel Courage");
	});

	// Kills a Discard that keeps the edit, and a form that waits on the API
	// when the reader's own account is already in the cache.
	test("paints the reader from the cache at once, and Discard puts it back", async () => {
		const { api } = userApi(0);
		api.get = () => new Promise(() => {});
		const { client } = mount(api);
		client.setQueryData(["account", "user", USER.slug], USER);

		await expect.element(textbox("Email")).toHaveValue(USER.email);
		await textbox("Slug").fill("muriel");
		await page.getByRole("button", { name: "Discard" }).click();

		await expect.element(textbox("Slug")).toHaveValue(USER.slug);
		await expect.element(save()).toBeDisabled();
	});

	// Kills a control that shows another choice than the saved one, one that
	// writes the digest, and a save that sends anything else.
	test("usage alerts are saved on Bencher Cloud", async () => {
		const { api, sent } = userApi(0);
		mount(api);
		const usageAlerts = page.getByRole("radiogroup", { name: "Usage alerts" });

		await expect
			.element(usageAlerts.getByRole("radio", { name: "Immediate" }))
			.toBeChecked();
		await usageAlerts.getByRole("radio", { name: "Never" }).click();
		await save().click();

		await expect.element(page.getByRole("status")).toHaveTextContent("Saved");
		expect(sent.map(({ body }) => body)).toEqual([{ usage_alert: "never" }]);
		await expect
			.element(usageAlerts.getByRole("radio", { name: "Never" }))
			.toBeChecked();
		await expect
			.element(page.getByRole("radio", { name: "Daily" }))
			.toBeChecked();
	});

	// Kills a control for emails a self-hosted server never sends.
	test("a self-hosted server shows no usage alerts", async () => {
		mount(userApi(0).api, { cloud: false });

		await expect
			.element(page.getByRole("radiogroup", { name: "Alert digest" }))
			.toBeVisible();
		expect(page.getByText("Usage alerts").query()).toBeNull();
	});

	// Kills a slug the API would refuse sent anyway, and a name left empty.
	test("holds Save back while a field cannot be saved", async () => {
		const { api } = userApi(0);
		mount(api);

		await textbox("Slug").fill("Muriel Bagge");
		await expect.element(save()).toBeDisabled();
		await textbox("Slug").fill(USER.slug);
		await textbox("Name").fill(" ");
		await expect.element(save()).toBeDisabled();
	});

	// Kills a page left on the old slug, whose user no longer answers, and a
	// reader the console still knows by it.
	test("a new slug moves the page and the reader to it", async () => {
		const { api } = userApi(0);
		const { history } = mount(api);

		await textbox("Slug").fill("muriel");
		await save().click();

		await expect.poll(() => history.get()).toBe("/users/muriel/settings");
		expect(kept.map(({ slug }) => slug)).toEqual(["muriel"]);
		await expect.element(textbox("Slug")).toHaveValue("muriel");
		await expect.element(save()).toBeDisabled();
	});

	// Kills a refusal said nowhere, and a form that drops the reader's edit when refused.
	test("a refusal says why and keeps the edit", async () => {
		const { api } = userApi(0, async () => {
			throw new ApiError(409, "client", '{"message":"Slug taken"}');
		});
		mount(api);

		await textbox("Slug").fill("muriel");
		await save().click();

		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("Slug taken");
		await expect.element(textbox("Slug")).toHaveValue("muriel");
		await expect.element(save()).toBeEnabled();
	});
});

describe("what the page knows", () => {
	/** An API whose user reads fail with `error`, and whose count is zero. */
	const failing = (error: ApiError) => {
		const { api } = userApi(0);
		const get = api.get;
		let fail = true;
		api.get = <T,>(path: string, signal?: AbortSignal) =>
			fail && path === `/v0/users/${USER.slug}`
				? Promise.reject(error)
				: get<T>(path, signal);
		return { api, heal: () => (fail = false) };
	};

	// Kills a form painted from the reader's hint, which holds no email, before
	// the API answers, by slug or by uuid.
	test("with nothing cached, the form waits for the API, by slug or uuid", async () => {
		for (const user of [USER.slug, USER.uuid]) {
			const held = userApi(0).api;
			const waiting: (() => void)[] = [];
			const get = held.get;
			held.get = <T,>(path: string, signal?: AbortSignal) =>
				new Promise<{ data: T; headers: Headers }>((resolve) => {
					waiting.push(() => resolve(get<T>(path, signal)));
				});
			mount(held, { user });
			await expect
				.element(page.getByRole("heading", { name: "Profile" }))
				.toBeVisible();
			expect(textbox("Email").query()).toBeNull();
			for (const answer of waiting) {
				answer();
			}
			await expect.element(textbox("Email")).toHaveValue(USER.email);
			dispose?.();
		}
	});

	// Kills a read failure that takes away the form the cache painted.
	test("a failed read keeps the form the cache painted", async () => {
		const { api } = failing(new ApiError(undefined, "network", "offline"));
		const { client } = mount(api);
		client.setQueryData(["account", "user", USER.slug], USER);

		await expect.element(textbox("Email")).toHaveValue(USER.email);
		await new Promise((resolve) => setTimeout(resolve, 50));
		await expect.element(textbox("Email")).toHaveValue(USER.email);
		expect(page.getByRole("alert").query()).toBeNull();
	});

	// Kills an unknown user left on a skeleton forever, and a Retry that asks nothing.
	test("an unknown user shows the failure, and Retry asks again", async () => {
		const { api, heal } = failing(new ApiError(404, "not_found", "{}"));
		mount(api, { reader: ADMIN });

		const alert = page.getByRole("alert");
		await expect.element(alert).toHaveTextContent("Profile did not load");
		heal();
		await alert.getByRole("button", { name: "Retry" }).click();
		await expect.element(textbox("Email")).toHaveValue(USER.email);
	});

	// Kills a change made elsewhere that never reaches an untouched form, and
	// one that overwrites what the reader is typing.
	test("a change made elsewhere reaches the form only while it is untouched", async () => {
		const { client } = mount(userApi(0).api);
		const key = ["account", "user", USER.slug];

		await expect.element(textbox("Name")).toHaveValue(USER.name);
		client.setQueryData(key, { ...USER, name: "Muriel Courage" });
		await expect.element(textbox("Name")).toHaveValue("Muriel Courage");

		await textbox("Slug").fill("muriel");
		client.setQueryData(key, { ...USER, name: "Courage Bagge" });
		await expect.element(textbox("Slug")).toHaveValue("muriel");
		await expect.element(textbox("Name")).toHaveValue("Muriel Courage");
	});
});

describe("legacy tokens", () => {
	// Kills a link drawn at no tokens, a confirmation asked with nothing to
	// revoke, and an email change held back for one.
	test("with none, there is no link and an email change asks nothing first", async () => {
		const { api, sent } = userApi(0, async () => USER);
		mount(api);

		await expect.element(textbox("Email")).toHaveValue(USER.email);
		await textbox("Email").fill("muriel@courage.example");
		await save().click();

		await expect
			.element(page.getByRole("status"))
			.toHaveTextContent("Confirm link sent");
		expect(sent.map(({ body }) => body)).toEqual([
			{ email: "muriel@courage.example" },
		]);
		expect(page.getByRole("alertdialog").query()).toBeNull();
		expect(legacyLink().query()).toBeNull();
	});

	// Kills an email change saved before the count says whether it revokes any.
	test("an email change waits for the count", async () => {
		const { api } = userApi(0);
		const get = api.get;
		api.get = <T,>(path: string, signal?: AbortSignal) =>
			path.includes("/tokens")
				? new Promise<never>(() => {})
				: get<T>(path, signal);
		mount(api);

		await textbox("Name").fill("Muriel Courage");
		await expect.element(save()).toBeEnabled();
		await textbox("Email").fill("muriel@courage.example");
		await expect.element(save()).toBeDisabled();
	});

	// Kills a failed count that holds an email change back without a word,
	// and a Retry that asks nothing.
	test("a failed count says so, and Retry asks again", async () => {
		const { api } = userApi(2);
		const get = api.get;
		let fail = true;
		api.get = <T,>(path: string, signal?: AbortSignal) =>
			fail && path.includes("/tokens")
				? Promise.reject(new ApiError(500, "server", "{}"))
				: get<T>(path, signal);
		mount(api);

		const alert = page.getByRole("alert");
		await expect.element(alert).toHaveTextContent("Legacy tokens did not load");
		fail = false;
		await alert.getByRole("button", { name: "Retry" }).click();
		await expect.element(legacyLink()).toHaveTextContent("2 legacy tokens");
		expect(page.getByRole("alert").query()).toBeNull();
	});

	// Kills a reader signed out for an email change that waits on its confirm
	// link, a field left showing an email not yet theirs, a status that does
	// not say where the link went or also says Saved, and one that outlives
	// the next edit.
	test("an email change the API holds for its confirm link keeps the reader signed in", async () => {
		const { api, sent } = userApi(0, async () => USER);
		mount(api);

		await textbox("Email").fill("muriel@courage.example");
		await save().click();

		await expect
			.element(page.getByRole("status"))
			.toHaveTextContent("Confirm link sent");
		await expect
			.element(page.getByRole("status"))
			.not.toHaveTextContent("Saved");
		await expect.element(textbox("Email")).toHaveValue(USER.email);
		expect(sent.map(({ body }) => body)).toEqual([
			{ email: "muriel@courage.example" },
		]);
		expect(signedOut).toBe(0);

		await textbox("Name").fill("Muriel Courage");
		await expect
			.poll(() => page.getByText(/^Confirm link sent/).query())
			.toBeNull();
	});

	// Kills a case-only edit, which the API reads as the same email, taken for
	// a change: signed out for nothing, or asked to revoke legacy tokens.
	test("a case-only email edit is saved, with no confirmation and no sign out", async () => {
		const { api, sent } = userApi(2, async (sent) => ({
			...USER,
			...(sent.body as object),
			email: USER.email,
		}));
		mount(api);

		await expect.element(legacyLink()).toHaveTextContent("2 legacy tokens");
		await textbox("Email").fill("Muriel@Nowhere.Example");
		await save().click();

		await expect.element(page.getByRole("status")).toHaveTextContent("Saved");
		expect(page.getByRole("alertdialog").query()).toBeNull();
		expect(sent).toHaveLength(1);
		expect(signedOut).toBe(0);
	});

	// Kills an admin signed out for changing another user's email, and that
	// user kept as the reader.
	test("another user's email change keeps the reader signed in", async () => {
		const { api, sent } = userApi(0);
		mount(api, { reader: ADMIN });

		await textbox("Email").fill("muriel@courage.example");
		await save().click();
		await page.getByRole("button", { name: "Change email" }).click();

		await expect.element(page.getByRole("status")).toHaveTextContent("Saved");
		expect(sent).toHaveLength(1);
		expect(signedOut).toBe(0);
		expect(kept).toEqual([]);
	});

	// Kills another user's email changed without asking, a confirmation that
	// does not say every session of theirs ends and their tokens are revoked,
	// and a Cancel that sends it anyway.
	test("another user's email change asks first, naming what happens to them", async () => {
		for (const [tokens, said] of [
			[
				2,
				"Every session of Muriel Bagge ends, and their 2 legacy tokens are revoked.",
			],
			[0, "Every session of Muriel Bagge ends."],
		] as const) {
			const { api, sent } = userApi(tokens);
			mount(api, { reader: ADMIN });

			await expect.element(textbox("Email")).toHaveValue(USER.email);
			await textbox("Email").fill("muriel@courage.example");
			await save().click();
			const dialog = page.getByRole("alertdialog");
			await expect
				.element(dialog)
				.toHaveTextContent(
					"Change Muriel Bagge's email to muriel@courage.example?",
				);
			await expect.element(dialog).toHaveTextContent(said);
			await dialog.getByRole("button", { name: "Cancel" }).click();
			expect(sent).toEqual([]);

			await save().click();
			await page.getByRole("button", { name: "Change email" }).click();
			await expect
				.poll(() => sent.map(({ body }) => body))
				.toEqual([{ email: "muriel@courage.example" }]);
			dispose?.();
			dispose = undefined;
		}
	});

	// Kills a link that waits for nothing, counts wrong, or is under 44 px on
	// a phone, an email change sent before the reader confirms, a Cancel that
	// sends it anyway, and a confirmation asked for a change that revokes
	// nothing.
	test("with some, a link counts them and an email change confirms first", async () => {
		// The API holds an email change for its confirm link and makes any other.
		let current = USER;
		const { api, sent } = userApi(2, async (change) => {
			if (!(change.body as { email?: string }).email) {
				current = { ...current, ...(change.body as object) };
			}
			return current;
		});
		mount(api);

		await expect.element(legacyLink()).toHaveTextContent("2 legacy tokens");
		// The browser's viewport is a phone's.
		expect(
			legacyLink().element().getBoundingClientRect().height,
		).toBeGreaterThanOrEqual(44);

		await textbox("Name").fill("Muriel Courage");
		await save().click();
		await expect.poll(() => sent.length).toBe(1);
		expect(page.getByRole("alertdialog").query()).toBeNull();

		await textbox("Email").fill("muriel@courage.example");
		await save().click();
		const dialog = page.getByRole("alertdialog");
		await expect
			.element(dialog)
			.toHaveTextContent("Your 2 legacy tokens will be revoked.");
		expect(sent).toHaveLength(1);

		await dialog.getByRole("button", { name: "Cancel" }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(sent).toHaveLength(1);
		await expect
			.element(textbox("Email"))
			.toHaveValue("muriel@courage.example");

		await save().click();
		await page.getByRole("button", { name: "Change email" }).click();
		await expect
			.element(page.getByRole("status"))
			.toHaveTextContent("Confirm link sent");
		expect(sent[1]?.body).toEqual({ email: "muriel@courage.example" });
		expect(signedOut).toBe(0);
	});
});

describe("linked accounts", () => {
	const GITHUB = {
		provider: "github",
		handle: "muriel-gh",
	} as JsonLinkedAccount;
	const GOOGLE = {
		provider: "google",
		handle: USER.email,
	} as JsonLinkedAccount;
	const card = () => page.getByRole("region", { name: "Linked accounts" });
	const unlink = (name: string) =>
		card().getByRole("button", { name: `Unlink ${name}` });

	/** The user API of a reader with `linked` accounts, answering each unlink with `answer`. */
	const linkedApi = (
		linked: JsonLinkedAccount[],
		answer: () => Promise<void> = async () => {},
	) => {
		const reads: string[] = [];
		const { api, sent } = userApi(0, async () => {
			await answer();
			return USER;
		});
		const get = api.get;
		api.get = async <T,>(path: string, signal?: AbortSignal) => {
			reads.push(path);
			return path === "/v0/auth/fresh"
				? { data: { providers: [], linked } as T, headers: new Headers() }
				: get<T>(path, signal);
		};
		return { api, sent, reads };
	};

	// Kills an unlink sent without the reader's confirmation, by the wrong
	// method or path, one that drops the other account or keeps its own, a card
	// left empty, and focus lost with the button that held it.
	test("each is listed, and Unlink confirms, then takes it away", async () => {
		const { api, sent, reads } = linkedApi([GITHUB, GOOGLE]);
		mount(api);

		await expect.element(card()).toHaveTextContent("GitHubmuriel-gh");
		await expect.element(card()).toHaveTextContent(`Google${USER.email}`);
		await unlink("GitHub").click();
		const dialog = page.getByRole("alertdialog", {
			name: "Unlink GitHub account muriel-gh?",
		});
		await dialog.getByRole("button", { name: "Cancel" }).click();
		await expect.element(dialog).not.toBeInTheDocument();
		expect(sent).toEqual([]);

		await unlink("GitHub").click();
		await dialog.getByRole("button", { name: "Unlink" }).click();
		await expect.poll(() => unlink("GitHub").query()).toBeNull();
		await expect
			.element(page.getByRole("heading", { name: "Profile" }))
			.toHaveFocus();
		await expect.element(card()).toHaveTextContent(`Google${USER.email}`);

		await unlink("Google").click();
		await page
			.getByRole("alertdialog")
			.getByRole("button", { name: "Unlink" })
			.click();
		await expect.poll(() => card().query()).toBeNull();
		expect(sent.map(({ method, path }) => `${method} ${path}`)).toEqual([
			"DELETE /v0/auth/providers/github",
			"DELETE /v0/auth/providers/google",
		]);
		expect(reads.filter((path) => path === "/v0/auth/fresh")).toHaveLength(1);
	});

	// Kills an empty card, for a reader with no linked account and on a server
	// built without the providers.
	test("a reader without one sees nothing of them", async () => {
		for (const { api } of [linkedApi([]), userApi(0)]) {
			mount(api);
			await expect.element(textbox("Email")).toHaveValue(USER.email);
			await new Promise((resolve) => setTimeout(resolve, 50));
			expect(card().query()).toBeNull();
			expect(page.getByRole("alert").query()).toBeNull();
			dispose?.();
			dispose = undefined;
		}
	});

	// Kills the admin's own accounts, or a button to unlink them, on another
	// user's Profile, also from the cache.
	test("a server admin sees none on another user's Profile", async () => {
		const { api, reads } = linkedApi([GITHUB]);
		const { client } = mount(api, { reader: ADMIN });
		client.setQueryData(["account", "linked"], [GITHUB]);

		await expect.element(textbox("Email")).toHaveValue(USER.email);
		expect(card().query()).toBeNull();
		expect(reads).not.toContain("/v0/auth/fresh");
	});

	// Kills an account taken for the reader's own because its slug is the one
	// that the console last kept for the reader.
	test("a server admin sees none on the Profile of a user who took their old slug", async () => {
		const { api, reads } = linkedApi([GITHUB]);
		mount(api, { reader: { ...ADMIN, slug: USER.slug } });

		await expect.element(textbox("Email")).toHaveValue(USER.email);
		await expect.poll(() => reads).toContain("/v0/auth/fresh");
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(card().query()).toBeNull();
	});

	// Kills an unlinked account that a read from before the unlink brings back.
	test("a read under way during an unlink does not bring the account back", async () => {
		const { api, reads } = linkedApi([GITHUB]);
		const { client } = mount(api);
		await expect.element(unlink("GitHub")).toBeVisible();

		let release = () => {};
		const held = new Promise<void>((resolve) => {
			release = resolve;
		});
		const get = api.get;
		api.get = async <T,>(path: string, signal?: AbortSignal) => {
			const answer = await get<T>(path, signal);
			await held;
			return answer;
		};
		const refetched = client.refetchQueries({
			queryKey: ["account", "linked"],
		});
		await expect
			.poll(() => reads.filter((path) => path === "/v0/auth/fresh"))
			.toHaveLength(2);

		await unlink("GitHub").click();
		await page
			.getByRole("alertdialog")
			.getByRole("button", { name: "Unlink" })
			.click();
		await expect.poll(() => card().query()).toBeNull();
		release();
		await refetched;
		await new Promise((resolve) => setTimeout(resolve, 50));
		expect(card().query()).toBeNull();
	});

	// Kills an unlink shown as done before the API agrees, a second one sent
	// meanwhile, and a refusal that says nothing or takes the account away.
	test("a refused unlink says why and keeps the account", async () => {
		let refuse: (error: unknown) => void = () => {};
		const { api, sent } = linkedApi(
			[GITHUB],
			() =>
				new Promise((_, reject) => {
					refuse = reject;
				}),
		);
		mount(api);

		await unlink("GitHub").click();
		await page
			.getByRole("alertdialog")
			.getByRole("button", { name: "Unlink" })
			.click();
		await expect.poll(() => sent.length).toBe(1);
		await expect.element(unlink("GitHub")).toBeDisabled();
		refuse(new ApiError(409, "client", '{"message":"The only way in"}'));

		await expect
			.element(card().getByRole("alert"))
			.toHaveTextContent("Bencher did not unlink GitHub: The only way in");
		await expect.element(unlink("GitHub")).toBeEnabled();
	});

	// Kills a refusal that stays on the card once another unlink worked.
	test("a later unlink clears the refusal of an earlier one", async () => {
		let refused = false;
		const { api } = linkedApi([GITHUB, GOOGLE], async () => {
			if (!refused) {
				refused = true;
				throw new ApiError(409, "client", "{}");
			}
		});
		mount(api);
		const confirm = page
			.getByRole("alertdialog")
			.getByRole("button", { name: "Unlink" });

		await unlink("GitHub").click();
		await confirm.click();
		await expect.element(card().getByRole("alert")).toBeVisible();
		await unlink("Google").click();
		await confirm.click();
		await expect.poll(() => unlink("Google").query()).toBeNull();
		await expect.element(unlink("GitHub")).toBeVisible();
		expect(card().getByRole("alert").query()).toBeNull();
	});

	// Kills an unlink the API holds for a fresh sign-in that only shows the
	// refusal, and one that needs a second press once the reader signed in.
	test("an unlink the API holds for a fresh sign-in asks for one, then goes on", async () => {
		const { api } = linkedApi([GITHUB]);
		const deletes: string[] = [];
		let asked = 0;
		const { send } = createApi({
			fetch: async (input) => {
				deletes.push(String(input));
				return deletes.length === 1
					? new Response('{"error_code":"fresh_sign_in"}', { status: 403 })
					: new Response(null, { status: 204 });
			},
			onUnauthorized: () => {},
			signInAgain: async () => {
				asked += 1;
				return true;
			},
		});
		mount({ ...api, send });

		await unlink("GitHub").click();
		await page
			.getByRole("alertdialog")
			.getByRole("button", { name: "Unlink" })
			.click();
		await expect.poll(() => card().query()).toBeNull();
		expect(asked).toBe(1);
		expect(deletes).toEqual([
			"/api/v0/auth/providers/github",
			"/api/v0/auth/providers/github",
		]);
	});

	// Kills a failed read that looks as if nothing were linked, and a Retry
	// that asks nothing.
	test("a failed read says so, and Retry asks again", async () => {
		const { api } = linkedApi([GITHUB]);
		const get = api.get;
		let fail = true;
		api.get = <T,>(path: string, signal?: AbortSignal) =>
			fail && path === "/v0/auth/fresh"
				? Promise.reject(new ApiError(500, "server", "{}"))
				: get<T>(path, signal);
		mount(api);

		const alert = page.getByRole("alert");
		await expect
			.element(alert)
			.toHaveTextContent("Linked accounts did not load");
		fail = false;
		await alert.getByRole("button", { name: "Retry" }).click();
		await expect.element(unlink("GitHub")).toBeVisible();
		expect(page.getByRole("alert").query()).toBeNull();
	});

	// Kills a long email that pushes Unlink, the page, or the dialog's title
	// past a phone's edge.
	test("a long email leaves Unlink on a 320 px phone", async () => {
		await page.viewport(320, 844);
		mount(
			linkedApi([{ ...GOOGLE, handle: `${"m".repeat(64)}@nowhere.example` }])
				.api,
		);
		await expect.element(unlink("Google")).toBeVisible();
		expect(
			unlink("Google").element().getBoundingClientRect().right,
		).toBeLessThanOrEqual(card().element().getBoundingClientRect().right);
		expect(document.documentElement.scrollWidth).toBeLessThanOrEqual(320);

		await unlink("Google").click();
		const dialog = page.getByRole("alertdialog");
		await expect.element(dialog).toBeVisible();
		const title = dialog.getByRole("heading").element();
		expect(title.scrollWidth).toBeLessThanOrEqual(title.clientWidth);
		await page.viewport(414, 896);
	});

	// Kills a card or a dialog that fails axe in either theme.
	test("the card and its dialog pass axe in both themes", async () => {
		for (const open of [false, true]) {
			await axeInBothThemes(async () => {
				mount(linkedApi([GITHUB, GOOGLE]).api);
				await expect.element(unlink("GitHub")).toBeVisible();
				if (open) {
					await unlink("GitHub").click();
					await expect.element(page.getByRole("alertdialog")).toBeVisible();
				}
				return () => {
					dispose?.();
					dispose = undefined;
				};
			});
		}
	});
});

describe("a server admin's switches", () => {
	const switchOf = (name: string) =>
		page.getByRole("button", { name, exact: true });

	// Kills a switch that sends anything but its own field flipped, one that
	// does not show the API's answer, and switches missing for a server admin
	// on another user's Profile.
	test("on another user's Profile, each switch flips its own field", async () => {
		const { api, sent } = userApi(0);
		mount(api, { reader: ADMIN });

		await expect
			.element(switchOf("Admin"))
			.toHaveAttribute("aria-pressed", "false");
		await expect
			.element(switchOf("Locked"))
			.toHaveAttribute("aria-pressed", "false");
		await switchOf("Admin").click();
		await expect
			.element(switchOf("Admin"))
			.toHaveAttribute("aria-pressed", "true");
		await switchOf("Locked").click();
		await expect
			.element(switchOf("Locked"))
			.toHaveAttribute("aria-pressed", "true");
		await switchOf("Locked").click();
		await expect
			.element(switchOf("Locked"))
			.toHaveAttribute("aria-pressed", "false");
		expect(sent).toEqual([
			{
				method: "PATCH",
				path: `/v0/users/${USER.uuid}`,
				body: { admin: true },
			},
			{
				method: "PATCH",
				path: `/v0/users/${USER.uuid}`,
				body: { locked: true },
			},
			{
				method: "PATCH",
				path: `/v0/users/${USER.uuid}`,
				body: { locked: false },
			},
		]);
		expect(kept).toEqual([]);
	});

	// Kills a refused switch said nowhere, or shown as flipped.
	test("a refused switch says why and stays as it was", async () => {
		const { api } = userApi(0, async () => {
			throw new ApiError(403, "forbidden", '{"message":"Not allowed"}');
		});
		mount(api, { reader: ADMIN });

		await switchOf("Admin").click();
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("Not allowed");
		await expect
			.element(switchOf("Admin"))
			.toHaveAttribute("aria-pressed", "false");
	});

	// Kills switches or a Users section shown to a reader who is not a server
	// admin, by their hint or their account.
	test("a reader who is not a server admin sees neither", async () => {
		mount(userApi(0).api);
		await expect.element(textbox("Email")).toHaveValue(USER.email);
		expect(switchOf("Admin").query()).toBeNull();
		expect(switchOf("Locked").query()).toBeNull();
		expect(page.getByRole("link", { name: "Users" }).query()).toBeNull();
		expect(kept).toEqual([]);
	});

	// Kills a reader's own account that does not decide their switches, and a
	// hint left behind the account's word on whether they are a server admin.
	test("the reader's own account decides, and the hint follows it", async () => {
		const own = { ...USER, admin: true };
		const { api, sent } = userApi(0, async (change) => ({
			...own,
			...(change.body as object),
		}));
		api.get = async <T,>(path: string) =>
			path.endsWith("/tokens?per_page=1")
				? { data: [] as T, headers: new Headers({ "X-Total-Count": "0" }) }
				: { data: own as T, headers: new Headers() };
		mount(api);

		await expect
			.element(switchOf("Admin"))
			.toHaveAttribute("aria-pressed", "true");
		await expect.poll(() => kept.map(({ admin }) => admin)).toEqual([true]);

		await switchOf("Admin").click();
		await expect
			.poll(() => kept.map(({ admin }) => admin))
			.toEqual([true, false]);
		expect(sent.map(({ body }) => body)).toEqual([{ admin: false }]);
		await expect.poll(() => switchOf("Admin").query()).toBeNull();
	});

	// Kills a Users section missing for a server admin, or leading elsewhere.
	test("a server admin's sections lead to Users", async () => {
		mount(userApi(0).api, { reader: ADMIN });
		await expect
			.element(
				page
					.getByRole("navigation", { name: "Account sections" })
					.getByRole("link", { name: "Users" }),
			)
			.toHaveAttribute("href", "/console/server/users");
	});

	// Kills switches that fail axe in either theme.
	test("pass axe in both themes", async () => {
		await axeInBothThemes(async () => {
			mount(userApi(0).api, { reader: ADMIN });
			await expect.element(switchOf("Admin")).toBeVisible();
			return () => {
				dispose?.();
				dispose = undefined;
			};
		});
	});
});

describe("the sections", () => {
	// Kills a rail drawn on a phone in place of the segmented control, and
	// the reverse on a wide screen.
	test("are a rail when wide and a segmented control on a phone", async () => {
		mount(userApi(0).api);
		const rail = page.getByRole("navigation", { name: "Account", exact: true });
		const segments = page.getByRole("navigation", { name: "Account sections" });

		await expect
			.element(segments.getByRole("link", { name: "Profile" }))
			.toBeVisible();
		expect(rail.query()).toBeNull();

		await page.viewport(1280, 800);
		await expect
			.element(rail.getByRole("link", { name: "Profile" }))
			.toBeVisible();
		expect(segments.query()).toBeNull();
		await page.viewport(414, 896);
	});
});

// Kills an email confirmation that fails axe in either theme.
test("the email confirmation passes axe in both themes", async () => {
	await axeInBothThemes(async () => {
		mount(userApi(2).api);
		await expect.element(legacyLink()).toHaveTextContent("2 legacy tokens");
		await textbox("Email").fill("muriel@courage.example");
		await save().click();
		await expect.element(page.getByRole("alertdialog")).toBeVisible();
		return () => {
			dispose?.();
			dispose = undefined;
		};
	});
});
