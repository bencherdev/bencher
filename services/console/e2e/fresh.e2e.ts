import type {
	BrowserContext,
	BrowserContextOptions,
	Page,
} from "@playwright/test";
import type { JsonOrganization } from "../src/types/bencher";
import { createOwnProject, unique } from "./api";
import { typeCode } from "./door";
import {
	RELAY,
	type Reader,
	SESSION_COOKIE,
	consolePath,
	expect,
	linkGitHub,
	provedAgo,
	seed,
	signedIn,
	test,
} from "./fixtures";
import { mailMark, mailedSignIn } from "./mail";
import { fromConsole, inSession, sessionOf, signUp } from "./session";

const HOUR = 60 * 60;

type NewContext = (options?: BrowserContextOptions) => Promise<BrowserContext>;

/**
 * A reader of the test's own who signed in an hour ago, past the 10 minutes a
 * key or a delete takes, and a browser signed in as them.
 */
const stale = async (newContext: NewContext) => {
	const reader = await signUp();
	provedAgo(reader.session, HOUR);
	const context = await newContext({ storageState: signedIn(reader) });
	return { reader, context, page: await context.newPage() };
};

const keysPath = (reader: Reader) => `/console/users/${reader.user.slug}/keys`;
const again = (page: Page) =>
	page.getByRole("dialog", { name: "Sign in again" });
const reveal = (page: Page) =>
	page.getByRole("dialog", { name: "Copy your new key" });

/** Ask for a key named `name` on the reader's Keys page, as far as the press of Create key. */
const createKey = async (page: Page, reader: Reader, name: string) => {
	await page.goto(keysPath(reader));
	await page.getByRole("button", { name: "New key" }).click();
	const form = page.getByRole("dialog", { name: "New key" });
	await form.getByRole("textbox", { name: "Name" }).fill(name);
	await form.getByRole("button", { name: "Create key" }).click();
};

test.describe("Sign in again", () => {
	// Kills a refusal for an old sign-in that shows only an error, a dialog
	// that offers no email, a code that proves nothing, and a key that needs
	// a second press of Create key once the reader signed in again.
	test("a new key asks to sign in again, and the code makes the key", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/^403 POST \/api\/v0\/users\/[^/]+\/keys$/);
		const { reader, page } = await stale(newContext);
		const name = unique("fresh-key");
		const mark = mailMark();
		await createKey(page, reader, name);

		await again(page).getByRole("button", { name: "Email a code" }).click();
		await expect(again(page).getByText(reader.user.email)).toBeVisible();
		const { code } = await mailedSignIn(reader.user.email, mark);
		await typeCode(page, code);
		await expect(again(page)).toBeHidden();
		await expect(reveal(page)).toContainText(name);
		await reveal(page).getByRole("button", { name: "Done" }).click();
		await expect(
			page
				.getByRole("table", { name: "Active keys" })
				.getByRole("row", { name: new RegExp(name) }),
		).toHaveCount(1);
	});

	// A fresh sign-in gives the session a new cookie, which every tab of the
	// browser shares. Kills a proof that leaves a copy of the old cookie alive,
	// a refusal of the old one that takes the new one from the browser, and a
	// console that signs the reader out for a request that the proof overtook.
	test("a fresh sign-in replaces the cookie, and every tab goes on", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(
			/^403 POST \/api\/v0\/users\/[^/]+\/keys$/,
			/^401 GET \/api\/v0\/users\/[^/]+\/keys/,
		);
		const { reader, context, page } = await stale(newContext);
		const name = unique("overtaken-key");
		const mark = mailMark();
		await createKey(page, reader, name);
		await again(page).getByRole("button", { name: "Email a code" }).click();
		const { code } = await mailedSignIn(reader.user.email, mark);

		// Another tab's request leaves with the old cookie, and reaches the API
		// only once the proof has replaced it.
		const tab = await context.newPage();
		// The console asks for no list again within 30 seconds, also in another
		// tab, so this one's clock is past them.
		await tab.clock.install({ time: Date.now() + 31_000 });
		let prove = () => {};
		const proved = new Promise<void>((resolve) => {
			prove = resolve;
		});
		let overtaken = 0;
		await tab.route(
			`${RELAY}/v0/users/*/keys**`,
			async (route) => {
				overtaken += 1;
				await proved;
				const { pathname, search } = new URL(route.request().url());
				const refused = await fromConsole<unknown>(
					"GET",
					`${pathname.slice("/api".length)}${search}`,
					{ cookie: [SESSION_COOKIE, reader.session] },
				);
				expect(refused.status).toBe(401);
				expect([...refused.cookies]).toEqual([]);
				await route.fulfill({ status: refused.status, json: refused.data });
			},
			{ times: 1 },
		);
		await tab.goto(keysPath(reader));
		await expect.poll(() => overtaken).toBe(1);

		await typeCode(page, code);
		await expect(reveal(page)).toContainText(name);
		prove();
		const row = (from: Page) =>
			from
				.getByRole("table", { name: "Active keys" })
				.getByRole("row", { name: new RegExp(name) });
		await expect(row(tab)).toHaveCount(1);
		await expect(tab).toHaveURL(new RegExp(`${keysPath(reader)}$`));
		await reveal(page).getByRole("button", { name: "Done" }).click();
		await expect(row(page)).toHaveCount(1);

		const session = await sessionOf(context);
		expect(session).not.toBe(reader.session);
		expect(
			(await inSession({ session }, "GET", "/v0/auth/session")).status,
		).toBe(200);
		expect((await inSession(reader, "GET", "/v0/auth/session")).status).toBe(
			401,
		);
	});

	// Kills a link that signs in anew, or that the asking tab never hears, so
	// its dialog waits for a code the reader will not type, and a used link
	// that sends a signed in reader to the door's Use another email.
	test("the link in another tab moves the dialog on, then ends", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(
			/^403 POST \/api\/v0\/users\/[^/]+\/keys$/,
			/^401 POST \/api\/v0\/auth\/link$/,
		);
		const { reader, context, page } = await stale(newContext);
		const name = unique("linked-key");
		const mark = mailMark();
		await createKey(page, reader, name);
		await again(page).getByRole("button", { name: "Email a code" }).click();
		const { link } = await mailedSignIn(reader.user.email, mark);

		const tab = await context.newPage();
		await tab.goto(link.toString());
		await expect(tab).toHaveURL(/\/console\//);
		await expect(again(page)).toBeHidden();
		await expect(reveal(page)).toContainText(name);
		// The same session, by its new cookie.
		const session = await sessionOf(context);
		expect(session).not.toBe(reader.session);
		expect((await inSession(reader, "GET", "/v0/auth/session")).status).toBe(
			401,
		);

		const used = await context.newPage();
		await used.goto(link.toString());
		await expect(used.getByRole("alert")).toHaveText("Expired");
		await expect(
			used.getByRole("link", { name: "Back to the console" }),
		).toHaveAttribute("href", /^\/console/);
		await expect(
			used.getByRole("button", { name: "Use another email" }),
		).toHaveCount(0);
	});

	// Kills a link that proves a session in a browser that never asked, or
	// that spends itself there, so the asking browser loses it.
	test("the link in another browser says where to open it, and proves nothing", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(
			/^403 POST \/api\/v0\/users\/[^/]+\/keys$/,
			/^403 POST \/api\/v0\/auth\/link$/,
		);
		const { reader, page } = await stale(newContext);
		const name = unique("elsewhere-key");
		const mark = mailMark();
		await createKey(page, reader, name);
		await again(page).getByRole("button", { name: "Email a code" }).click();
		const { code, link } = await mailedSignIn(reader.user.email, mark);

		const other = await (
			await newContext({ storageState: signedIn(reader) })
		).newPage();
		await other.goto(link.toString());
		await expect(other.getByRole("alert")).toHaveText(
			"Open this link on the device where you were asked",
		);
		await expect(other).toHaveURL(/\/auth\/confirm/);
		await expect(again(page)).toBeVisible();

		await typeCode(page, code);
		await expect(reveal(page)).toContainText(name);
	});

	// Kills a provider that leaves this tab, and the reader's half made key,
	// rather than signing in again in a window of its own, and a dialog that
	// never hears its proof.
	test("a provider pinned to the reader signs in again in its own window", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/^403 POST \/api\/v0\/users\/[^/]+\/keys$/);
		const { reader, context, page } = await stale(newContext);
		const state = "fresh-state";
		const started: string[] = [];
		await context.route(`${RELAY}/v0/auth/fresh`, (route) =>
			route.fulfill({ json: { providers: ["github"] } }),
		);
		await context.route(
			`${RELAY}/v0/auth/fresh/providers/github/start`,
			(route) => {
				started.push(route.request().method());
				return route.fulfill({
					json: {
						url: `https://github.example/login/oauth/authorize?state=${state}`,
					},
				});
			},
		);
		await context.route("https://github.example/**", (route) =>
			route.fulfill({ contentType: "text/plain", body: "GitHub" }),
		);
		// The suite's API signs in with no GitHub, so this stands in for its proof.
		await context.route(`${RELAY}/v0/auth/providers/github/finish`, (route) => {
			provedAgo(reader.session, 0);
			return route.fulfill({ json: { proved: new Date().toISOString() } });
		});
		const name = unique("github-key");
		await createKey(page, reader, name);

		const opened = page.waitForEvent("popup");
		await again(page)
			.getByRole("button", { name: "Continue with GitHub" })
			.click();
		const popup = await opened;
		await expect(popup).toHaveURL(/^https:\/\/github\.example\//);
		expect(started).toEqual(["POST"]);
		await expect(page).toHaveURL(new RegExp(`${keysPath(reader)}$`));

		const closed = popup.waitForEvent("close");
		// The return page closes its own window, and a `goto` whose response
		// goes with it fails in Playwright, so the window navigates itself and
		// only its close is awaited.
		await popup.evaluate(
			(url) => location.assign(url),
			`${seed.console_url}/auth/github?${new URLSearchParams({ code: "c", state })}`,
		);
		await closed;
		await expect(again(page)).toBeHidden();
		await expect(reveal(page)).toContainText(name);
	});

	// Kills a Cancel that makes the key anyway, or that loses what the reader
	// typed and why nothing was made, or cuts the reason short on a phone.
	test("Cancel keeps the form and says why the key was not made", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/^403 POST \/api\/v0\/users\/[^/]+\/keys$/);
		const { reader, page } = await stale(newContext);
		await page.setViewportSize({ width: 390, height: 844 });
		const name = unique("cancelled-key");
		await createKey(page, reader, name);
		await again(page).getByRole("button", { name: "Cancel" }).click();
		const form = page.getByRole("dialog", { name: "New key" });
		const reason = form.getByRole("alert");
		await expect(reason).toHaveText(
			"Bencher did not make the key: This needs a browser session signed in within the last 10 minutes",
		);
		// Every line of the reason ends inside its box, so none of it is cut.
		expect(
			await reason.evaluate((element) => {
				const range = document.createRange();
				range.selectNodeContents(element);
				const box = element.getBoundingClientRect();
				return [...range.getClientRects()].every(
					(line) => line.right <= box.right + 0.5,
				);
			}),
		).toBe(true);
		await expect(form.getByRole("textbox", { name: "Name" })).toHaveValue(name);
		await form.getByRole("button", { name: "Cancel" }).click();
		await expect(
			page
				.getByRole("table", { name: "Active keys" })
				.getByRole("row", { name: new RegExp(name) }),
		).toHaveCount(0);
	});

	// Kills an unlink that never reaches the API, one that needs no fresh
	// sign-in, and one that the dialog's proof leaves undone.
	test("unlinking an account asks to sign in again, then unlinks it", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/^403 DELETE \/api\/v0\/auth\/providers\/github$/);
		const { reader, context, page } = await stale(newContext);
		linkGitHub(reader, "le-quack-gh");
		const mark = mailMark();
		await page.goto(`/console/users/${reader.user.slug}/settings`);
		const linked = page.getByRole("region", { name: "Linked accounts" });
		await expect(linked).toContainText("le-quack-gh");
		await linked.getByRole("button", { name: "Unlink GitHub" }).click();
		await page
			.getByRole("alertdialog")
			.getByRole("button", { name: "Unlink" })
			.click();

		await again(page).getByRole("button", { name: "Email a code" }).click();
		const { code } = await mailedSignIn(reader.user.email, mark);
		await typeCode(page, code);
		await expect(again(page)).toBeHidden();
		await expect(linked).toHaveCount(0);
		const session = await sessionOf(context);
		expect(
			(await inSession({ session }, "GET", "/v0/auth/fresh")).data,
		).toEqual({ providers: [], linked: [] });
	});

	// Kills a delete that needs no fresh sign-in, and one that the dialog's
	// proof leaves undone.
	test("deleting a project asks to sign in again, then deletes it", async ({
		allowErrors,
		newContext,
		request,
	}) => {
		allowErrors(/^403 DELETE \/api\/v0\/projects\/[^/]+$/);
		const { reader, page } = await stale(newContext);
		const project = await createOwnProject(request, reader);
		const mark = mailMark();
		await page.goto(consolePath(project.slug, "settings"));
		await page.getByRole("button", { name: "Delete project" }).click();
		const dialog = page.getByRole("alertdialog", {
			name: `Delete ${project.slug}?`,
		});
		await dialog
			.getByRole("textbox", { name: `Type ${project.slug} to confirm` })
			.fill(project.slug);
		await dialog.getByRole("button", { name: "Delete project" }).click();

		await again(page).getByRole("button", { name: "Email a code" }).click();
		const { code } = await mailedSignIn(reader.user.email, mark);
		await typeCode(page, code);
		await expect(page).not.toHaveURL(/\/settings$/);
		const read = await request.get(
			`${seed.api_url}/v0/projects/${project.slug}`,
			{ headers: { Authorization: `Bearer ${reader.key}` } },
		);
		expect(read.status()).toBe(404);
	});

	// Kills an invitation, which grants Leader, that a sign-in more than 10
	// minutes old sends, and one that the dialog's proof leaves unsent.
	test("an invite asks to sign in again, then sends", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/^403 POST \/api\/v0\/organizations\/[^/]+\/members$/);
		const { reader, page } = await stale(newContext);
		const [own] = (
			await inSession<JsonOrganization[]>(reader, "GET", "/v0/organizations")
		).data;
		const email = `${unique("courage").replace(" ", "-")}@nowhere.example`;
		const mark = mailMark();
		await page.goto(`/console/organizations/${own?.slug}/members`);
		await page.getByRole("textbox", { name: "Email" }).fill(email);
		await page.getByRole("button", { name: "Send invite" }).click();

		await again(page).getByRole("button", { name: "Email a code" }).click();
		const { code } = await mailedSignIn(reader.user.email, mark);
		await typeCode(page, code);
		await expect(page.getByRole("main").getByRole("status")).toHaveText(
			`Invitation sent to ${email}`,
		);
		await expect(
			page
				.getByRole("table", { name: "Pending invites" })
				.getByRole("row", { name: new RegExp(email) }),
		).toHaveCount(1);
	});
});
