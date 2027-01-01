import { randomUUID } from "node:crypto";
import type { BrowserContext, Page } from "@playwright/test";
import { createReader } from "./api";
import { axeInBothThemes } from "./axe";
import { continueWithEmail, typeCode } from "./door";
import {
	READER_KEY,
	SESSION_COOKIE,
	sessionCookie,
	ended,
	expect,
	consolePath,
	hintOf,
	provedAgo,
	seed,
	signedIn,
	signedOut,
	test,
	RELAY,
} from "./fixtures";
import { GITHUB_FINISH, finishGitHub, startGitHub } from "./github";
import { mailMark, mailedSignIn } from "./mail";
import { sentry } from "./sentry";
import { fromConsole, inSession, sessionOf, signUp } from "./session";

// The app the harness configures: it calls itself ChatGPT, but it is served from
// client.example, and the browser never really reaches its redirects.
const CLIENT_ID = "https://client.example/oauth/client.json";
const CALLBACK = "https://client.example/callback";
// Loopback redirects match on any port.
const LOOPBACK = "http://127.0.0.1:61017/callback";
const CHALLENGE = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const CONSENT = "/auth/authorize";

const PROJECT_SCOPES = "projects:read projects:write";
// A page of the console that a sign in would return to, but for the request.
const wayBack = Buffer.from(consolePath(seed.projects.hashbrown.slug)).toString(
	"base64",
);
const keptReturn = (page: Page) =>
	page.evaluate(() => localStorage.getItem("BENCHER_RETURN"));

const authorizeUrl = (redirectUri: string, state: string, scope: string) =>
	`${seed.api_url}/oauth/authorize?${new URLSearchParams({
		response_type: "code",
		client_id: CLIENT_ID,
		redirect_uri: redirectUri,
		code_challenge: CHALLENGE,
		code_challenge_method: "S256",
		scope,
		state,
	})}`;

/** Start an app's request to connect, as its browser would, landing on the consent page. */
const connect = async (
	page: Page,
	redirectUri = CALLBACK,
	scope = PROJECT_SCOPES,
) => {
	const state = randomUUID();
	await page.route(`${new URL(redirectUri).origin}/**`, (route) =>
		route.fulfill({ contentType: "text/plain", body: "Connected" }),
	);
	await page.goto(authorizeUrl(redirectUri, state, scope));
	await expect(page).toHaveURL(
		new RegExp(`${CONSENT}\\?request=[0-9a-f-]{36}$`),
	);
	const uuid = new URL(page.url()).searchParams.get("request") ?? "";
	return { uuid, state };
};

/** The query the browser arrived at the app with. */
const arrived = async (page: Page, redirectUri = CALLBACK) => {
	await expect(page).toHaveURL(
		(url) => `${url.origin}${url.pathname}` === redirectUri,
	);
	return new URL(page.url()).searchParams;
};

const heading = (page: Page) => page.getByRole("heading", { level: 1 });
const approve = (page: Page) =>
	page.getByRole("button", { name: "Approve", exact: true });
const main = (page: Page) => page.getByRole("main");
/** What the page's error reporter would send of `event`, once it loads, with the page idle. */
const reported = async (page: Page, event: object) => {
	const report = () =>
		page.evaluate((event) => {
			type Filter = (event: unknown, hint: object) => unknown;
			type Scope = {
				getClient: () =>
					| undefined
					| { getOptions: () => { beforeSend?: Filter } };
			};
			const carrier =
				(globalThis as { __SENTRY__?: Record<string, unknown> }).__SENTRY__ ??
				{};
			const [filter] = Object.values(carrier).flatMap((sdk) => {
				const beforeSend = (
					sdk as undefined | { defaultCurrentScope?: Scope }
				)?.defaultCurrentScope
					?.getClient()
					?.getOptions().beforeSend;
				return beforeSend ? [beforeSend] : [];
			});
			return filter ? JSON.stringify(filter(event, {})) : undefined;
		}, event);
	await expect.poll(report, { timeout: 15_000 }).toContain("[Filtered]");
	return (await report()) ?? "";
};
const hint = (page: Page) =>
	page.evaluate((key) => localStorage.getItem(key), READER_KEY);
const keyField = (page: Page) =>
	page.getByLabel("Or approve with a user API key");
/** A session signed in since the page drew itself for a reader who is not signed in. */
const signInElsewhere = async (page: Page) => {
	await expect(keyField(page)).toBeVisible();
	await page.context().addCookies([sessionCookie(seed.member.session)]);
};
const signedInAs = (page: Page, email: string) =>
	expect(main(page)).toContainText(new RegExp(`signed in as\\s*${email}`));

test.describe("signed in", () => {
	test.use({ storageState: signedIn(seed.member) });

	// Kills a consent page that sends the browser anywhere but the app's
	// registered redirect, or without the code and the app's own state.
	test("approving sends the browser to the app with a code", async ({
		page,
	}) => {
		const { state } = await connect(page);
		await signedInAs(page, seed.member.user.email);
		await approve(page).click();

		const query = await arrived(page);
		expect(query.get("code")).toMatch(/^bencher_code_[A-Za-z0-9]{30}$/);
		expect(query.get("state")).toBe(state);
		expect(query.get("iss")).toBe(seed.api_url);
	});

	// Kills a page that can be framed to trick a click on Approve, or that hands
	// its address, the request's only capability, to another site.
	test("the page cannot be framed and keeps its address", async ({ page }) => {
		const thirdParty: string[] = [];
		page.on("request", (request) => {
			if (request.url().includes("googletagmanager")) {
				thirdParty.push(request.url());
			}
		});
		const { uuid } = await connect(page);
		const response = await page.goto(`${CONSENT}?request=${uuid}`);
		const headers = response?.headers() ?? {};
		expect(headers["content-security-policy"]).toContain(
			"frame-ancestors 'none'",
		);
		expect(headers["referrer-policy"]).toBe("no-referrer");
		expect(headers["cache-control"]).toBe("no-store");
		await expect(approve(page)).toBeVisible();
		expect(thirdParty).toEqual([]);
	});

	// Kills a page whose HTML repeats its address, the request's only
	// capability, where the page's script does not read it from the address.
	test("the page never repeats its request in its HTML", async ({
		page,
		request,
	}) => {
		const { uuid } = await connect(page);
		const html = await (await request.get(`${CONSENT}?request=${uuid}`)).text();
		expect(html.toLowerCase()).not.toContain(uuid);
	});

	// Kills a page that names the app by the name it gives itself, hides what it
	// may do (writing reads too), or hides where the answer goes.
	test("the app is named by its host first", async ({ page }) => {
		await connect(page);
		await expect(heading(page)).toHaveText("Connect client.example to Bencher");
		await expect(main(page)).toContainText(/calls itself\s*ChatGPT/);
		await expect(page.getByRole("listitem")).toHaveText([
			"View your projects and their results, including private projects",
			"View, create, and change data in your projects, including private projects, such as reports, thresholds, and alerts, and submit runs that create projects or claim unclaimed organizations",
		]);
		await expect(main(page)).toContainText(/returns to\s*client\.example/);
	});

	// Kills a page that shows an identity scope by its raw name, or not at all.
	test("identity scopes are said in plain words", async ({ page }) => {
		await connect(page, CALLBACK, "openid email profile projects:read");
		await expect(page.getByRole("listitem")).toHaveText([
			"View your email address and whether it is verified",
			"Know which Bencher account you are signed in as",
			"View your name and username",
			"View your projects and their results, including private projects",
		]);
	});

	// Kills a page that hides where a loopback answer goes, or refuses one.
	test("a loopback redirect returns to its host", async ({ page }) => {
		const { state } = await connect(page, LOOPBACK);
		await expect(main(page)).toContainText(/returns to\s*127\.0\.0\.1/);
		await approve(page).click();
		expect((await arrived(page, LOOPBACK)).get("state")).toBe(state);
	});

	// Kills a badge shown for an app the API does not vouch for, or never shown.
	test("the verified badge is the API's to give", async ({ page }) => {
		await connect(page);
		await expect(page.getByText("Verified", { exact: true })).toBeVisible();

		await page.route(`${RELAY}/v0/oauth/authorizations/*`, async (route) => {
			const response = await route.fetch();
			const json = await response.json();
			json.client.verified = false;
			await route.fulfill({ response, json });
		});
		await page.reload();
		await expect(heading(page)).toHaveText("Connect client.example to Bencher");
		await expect(page.getByText("Verified", { exact: true })).toHaveCount(0);
	});

	// Kills a page that shows a request answered elsewhere as a raw error, or
	// offers to answer it again, whether it learns so loading or answering.
	test("a request answered elsewhere says so", async ({
		allowErrors,
		page,
		request,
	}) => {
		allowErrors(
			/^409 (GET|POST) \/api\/v0\/oauth\/authorizations\/[0-9a-f-]{36}$/,
		);
		const { uuid } = await connect(page);
		await expect(approve(page)).toBeVisible();
		const answer = await request.post(
			`${seed.api_url}/v0/oauth/authorizations/${uuid}`,
			{
				headers: { Authorization: `Bearer ${seed.member.key}` },
				data: { approve: true },
			},
		);
		expect(answer.status()).toBe(200);
		const answered = page.getByText(
			"This request to connect was already answered.",
		);

		await approve(page).click();
		await expect(answered).toBeVisible();
		await expect(approve(page)).toHaveCount(0);
		await expect(heading(page)).toBeFocused();

		await page.reload();
		await expect(answered).toBeVisible();
		await expect(approve(page)).toHaveCount(0);
	});

	// Kills a signed in visit to sign in that drops the request for the console.
	test("signing in again returns to the request", async ({ page }) => {
		const { uuid } = await connect(page);
		await page.goto(`/auth/login?authorization=${uuid}`);
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
	});

	// Kills a sign in that returns to the page asked for over a pending request,
	// or keeps that page for a later sign in.
	test("a pending request wins over the page asked for", async ({ page }) => {
		const { uuid } = await connect(page);
		await page.goto(
			`/auth/login?${new URLSearchParams({ authorization: uuid, back: wayBack })}`,
		);
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		expect(await keptReturn(page)).toBeNull();
	});

	// Kills a session approval sent without the session's cookie.
	test("approving with the session binds the grant to the reader", async ({
		page,
	}) => {
		const sent: (string | undefined)[] = [];
		page.on("request", async (request) => {
			if (
				request.method() === "POST" &&
				request.url().startsWith(`${RELAY}/v0/oauth/authorizations/`)
			) {
				sent.push((await request.allHeaders()).cookie);
			}
		});
		await connect(page);
		await approve(page).click();
		await arrived(page);
		expect(sent).toHaveLength(1);
		expect(sent[0]).toContain(`${SESSION_COOKIE}=`);
	});
});

test.describe("signed in as a reader of the test's own", () => {
	// Kills a different account that leaves the session alive or its hint
	// behind, or leaves the page for the console.
	test("a different account signs out and stays", async ({ newContext }) => {
		const reader = await createReader();
		const page = await (
			await newContext({ storageState: signedIn(reader) })
		).newPage();
		const { uuid } = await connect(page);
		await page.getByRole("button", { name: "Use a different account" }).click();

		await expect(page.getByRole("link", { name: "Sign in" })).toBeVisible();
		await expect(
			page.getByRole("heading", { name: "Sign in to approve" }),
		).toBeFocused();
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		expect(await hint(page)).toBeNull();
		expect((await inSession(reader, "GET", "/v0/auth/session")).status).toBe(
			401,
		);
	});

	// Kills a session that ended while the page was open left signed in, or
	// shown as a raw error.
	test("approving after the session ends asks to sign in again", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/^401 POST \/api\/v0\/oauth\/authorizations\/[0-9a-f-]{36}$/);
		const reader = await createReader();
		const page = await (
			await newContext({ storageState: signedIn(reader) })
		).newPage();
		await connect(page);
		await signedInAs(page, reader.user.email);
		await inSession(reader, "DELETE", "/v0/auth/session");
		await approve(page).click();

		await expect(page.getByRole("alert")).toHaveText(
			"Your session ended. Sign in again, or approve with a user API key.",
		);
		await expect(page.getByRole("link", { name: "Sign in" })).toBeVisible();
		await expect(
			page.getByRole("heading", { name: "Sign in to approve" }),
		).toBeFocused();
		expect(await hint(page)).toBeNull();
	});
});

test.describe("signed in to a session that ended", () => {
	test.use({ storageState: signedIn(ended(seed.member)) });

	// Kills a consent page that offers Approve on a session the API has
	// ended, or keeps the reader's hint for it.
	test("the page asks to sign in and forgets the hint", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		await connect(page);
		await expect(
			page.getByRole("heading", { name: "Sign in to approve" }),
		).toBeVisible();
		await expect(approve(page)).toHaveCount(0);
		await expect.poll(() => hint(page)).toBeNull();
	});
});

test.describe("signed out", () => {
	test.use({ storageState: signedOut });

	// Kills a denial that hands the app a code, loses its state, or goes with
	// a session cookie the browser holds.
	test("denying sends the browser back without a code", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const cookies: (string | undefined)[] = [];
		page.on("request", async (request) => {
			if (
				request.method() === "POST" &&
				request.url().startsWith(`${RELAY}/v0/oauth/authorizations/`)
			) {
				cookies.push((await request.allHeaders()).cookie);
			}
		});
		const { state } = await connect(page);
		await signInElsewhere(page);
		await page.getByRole("button", { name: "Deny" }).click();

		const query = await arrived(page);
		expect(cookies).toEqual([undefined]);
		expect(query.get("error")).toBe("access_denied");
		expect(query.get("state")).toBe(state);
		expect(query.get("iss")).toBe(seed.api_url);
		expect(query.get("code")).toBeNull();
	});

	// Kills a pasted key kept as a session, or anywhere else in the browser,
	// sent anywhere but the decision's body, sent with a session cookie the
	// browser holds, or refused for the spaces a paste carries.
	test("a pasted user key approves and is kept nowhere", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const decisions: { headers: Record<string, string>; body: unknown }[] = [];
		page.on("request", async (request) => {
			if (
				request.method() === "POST" &&
				request.url().startsWith(`${RELAY}/v0/oauth/authorizations/`)
			) {
				decisions.push({
					headers: await request.allHeaders(),
					body: request.postDataJSON(),
				});
			}
		});
		const { state } = await connect(page);
		await signInElsewhere(page);
		const key = seed.outsider.key;
		await keyField(page).fill(`  ${key}  `);
		await page.getByRole("button", { name: "Approve with key" }).click();

		const query = await arrived(page);
		expect(query.get("code")).toMatch(/^bencher_code_/);
		expect(query.get("state")).toBe(state);
		expect(decisions).toHaveLength(1);
		expect(decisions[0]?.body).toEqual({ approve: true, key });
		expect(decisions[0]?.headers).not.toHaveProperty("authorization");
		expect(decisions[0]?.headers).not.toHaveProperty("cookie");

		// Back on the console in the same tab, nothing it keeps holds the key.
		await page.goto("/robots.txt");
		const kept = await page.evaluate(() => ({
			local: { ...localStorage },
			session: { ...sessionStorage },
		}));
		expect(JSON.stringify(kept)).not.toContain(key);
		expect(kept.local).not.toHaveProperty(READER_KEY);
	});

	// Kills a consent page whose error reports carry a pasted key or the
	// request's UUID. The console under test reports nowhere, so this reads the
	// filter the reporter was given once it loads, with the page idle, and runs
	// it on an event holding both.
	test("error reports filter out API keys and the request", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const { uuid } = await connect(page);
		await expect(page.getByRole("button", { name: "Deny" })).toBeVisible();

		const key = `bencher_user_${"a".repeat(30)}`;
		const filtered = await reported(page, {
			message: `Bearer ${key} at ${uuid}`,
			transaction: `GET /v0/oauth/authorizations/${uuid}`,
			request: {
				url: `${seed.console_url}${CONSENT}?request=${uuid.toUpperCase()}`,
				query_string: `request=${uuid}`,
			},
			breadcrumbs: [
				{
					category: "fetch",
					data: { url: `/v0/oauth/authorizations/${uuid}` },
				},
			],
		});
		expect(filtered).not.toContain(key);
		expect(filtered.toLowerCase()).not.toContain(uuid);
	});

	// Kills a page that sends a project key to approve, or refuses it without
	// saying why.
	test("a project key is refused before it is sent", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const answers: string[] = [];
		page.on("request", (request) => {
			if (
				request.method() === "POST" &&
				request.url().startsWith(`${RELAY}/v0/oauth/`)
			) {
				answers.push(request.url());
			}
		});
		const { uuid } = await connect(page);
		await keyField(page).fill(`bencher_run_${"a".repeat(30)}`);
		await page.getByRole("button", { name: "Approve with key" }).click();

		await expect(
			page.getByText(
				"A project API key (bencher_run_) cannot approve a request to connect.",
				{ exact: false },
			),
		).toBeVisible();
		expect(answers).toEqual([]);
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
	});

	// Kills a page that navigates, or offers an answer, for a request it cannot load.
	test("an unknown or malformed request is an error", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(
			/^401 GET \/api\/v0\/auth\/session$/,
			/^404 GET \/api\/v0\/oauth\/authorizations\/[0-9a-f-]{36}$/,
		);
		const reads: string[] = [];
		page.on("request", (request) => {
			if (request.url().startsWith(`${RELAY}/v0/oauth/`)) {
				reads.push(request.url());
			}
		});

		await page.goto(`${CONSENT}?request=not-a-uuid`);
		await expect(
			page.getByText("This link to connect an app is not valid."),
		).toBeVisible();
		expect(reads).toEqual([]);

		const unknown = randomUUID();
		await page.goto(`${CONSENT}?request=${unknown}`);
		await expect(
			page.getByText("This request to connect is no longer available.", {
				exact: false,
			}),
		).toBeVisible();
		expect(reads).toHaveLength(1);
		await expect(page).toHaveURL(`${CONSENT}?request=${unknown}`);
		await expect(main(page).getByRole("button")).toHaveCount(0);
		await expect(main(page).getByRole("link")).toHaveCount(0);
	});

	// Kills a page that shows the text of its link, or one text for every error.
	test("an error is told in the console's own words", async ({ page }) => {
		for (const [error, text] of [
			["invalid_request", "The app's request to connect was not valid."],
			[
				"invalid_client",
				"Bencher could not verify the app that asked to connect.",
			],
			[
				"temporarily_unavailable",
				"Bencher is too busy to take the app's request right now.",
			],
			[
				"invalid_redirect_uri",
				"The app asked to send you somewhere it has not registered.",
			],
			[
				"Sign in again at evil.example",
				"The app's request to connect could not be completed.",
			],
		] as const) {
			await page.goto(`${CONSENT}?${new URLSearchParams({ error })}`);
			await expect(page.getByRole("alert")).toContainText(text);
			await expect(page.getByText("evil.example")).toHaveCount(0);
		}
	});

	// Kills a sign up that drops the request.
	test("signing up keeps the request", async ({ allowErrors, page }) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const { uuid } = await connect(page);
		await page.getByRole("link", { name: "Sign up" }).click();
		await expect(page).toHaveURL(`/auth/signup?authorization=${uuid}`);
	});

	// Kills a sign in that drops the request on the way through its email, that
	// lands anywhere but the consent page once the code is in, or that asks
	// again because its email was typed in capitals.
	test("signing in by code returns to the request", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const { user } = await signUp();
		const { uuid, state } = await connect(page);
		await page.getByRole("link", { name: "Sign in" }).click();
		await expect(page).toHaveURL(`/auth/login?authorization=${uuid}`);
		// The API reads an email in capitals as the same email.
		const { code } = await continueWithEmail(page, user.email.toUpperCase());
		await typeCode(page, code);

		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		await signedInAs(page, user.email);
		await approve(page).click();
		expect((await arrived(page)).get("state")).toBe(state);
	});

	// Kills a link that signs in a browser that did not start the sign in, so
	// a link planted on someone else signs them in to its account unasked, one
	// that carries the starter's request into that browser, and a report to
	// Sentry that carries the link's secret.
	test("a link from another browser asks before signing in, and lands on no request", async ({
		allowErrors,
		page,
		newContext,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const { user } = await signUp();
		await connect(page);
		await page.getByRole("link", { name: "Sign in" }).click();
		const { link } = await continueWithEmail(page, user.email);
		expect(link.origin).toBe(seed.console_url);
		expect(link.pathname).toBe("/auth/confirm");
		expect(link.search).toBe("");
		const fresh = await (await newContext()).newPage();
		const envelopes = await sentry(fresh, "accept");
		await fresh.goto(link.href);

		const signIn = fresh.getByRole("button", {
			name: `Sign in as ${user.email}`,
		});
		await expect(signIn).toBeVisible();
		await expect(fresh).toHaveURL("/auth/confirm");
		expect(await hint(fresh)).toBeNull();
		// The page's load reaches Sentry while the link still waits.
		await expect
			.poll(() =>
				envelopes.some((envelope) => envelope.includes("/auth/confirm")),
			)
			.toBe(true);
		await signIn.click();
		// A new account with no project lands on onboarding, where a sign in with no request goes.
		await fresh.waitForURL("/console/onboard/project");
		expect(await hint(fresh)).toBe(hintOf({ user }));
		const secret = link.hash.slice(1);
		expect(secret).not.toBe("");
		for (const envelope of envelopes) {
			expect(envelope).not.toContain(secret);
		}
	});

	// Kills a provider sign in that drops the request on its way to the provider,
	// or logs where it goes.
	test("a provider sign in carries the request", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const logged: string[] = [];
		page.on("console", (message) => logged.push(message.text()));
		const { uuid } = await connect(page);
		const { started } = await startGitHub(
			page,
			`/auth/login?authorization=${uuid}`,
		);

		expect(started).toEqual([{ authorization: uuid }]);
		expect(logged.filter((text) => text.includes("github.example"))).toEqual(
			[],
		);
	});

	// Kills a provider sign in that lands on the console instead of the request,
	// or that asks the browser that started it to sign in again.
	test("signing in with a provider returns to the request", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const { uuid } = await connect(page);
		const { state } = await startGitHub(
			page,
			`/auth/login?authorization=${uuid}`,
		);
		await finishGitHub(page, state, uuid);
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		await expect(approve(page)).toBeVisible();
	});

	// Kills a provider sign in that returns to the page asked for over a pending
	// request, or keeps that page for a later sign in.
	test("signing in with a provider returns to the request over the page asked for", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
		const { uuid } = await connect(page);
		const { state } = await startGitHub(
			page,
			`/auth/login?${new URLSearchParams({ authorization: uuid, back: wayBack })}`,
		);
		await finishGitHub(page, state, uuid);
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		expect(await keptReturn(page)).toBeNull();
	});

	// Kills a refused provider sign-in that signs anything in, says nothing, or
	// sends the reader back to sign in without the request.
	test("a refused provider sign in keeps the request", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(
			/^401 GET \/api\/v0\/auth\/session$/,
			/^401 POST \/api\/v0\/auth\/providers\/github\/finish$/,
		);
		const { uuid } = await connect(page);
		const { state } = await startGitHub(
			page,
			`/auth/login?authorization=${uuid}`,
		);
		await page.route(GITHUB_FINISH, (route) =>
			route.fulfill({
				status: 401,
				json: { error_code: "provider_refused", message: "The sign-in failed" },
			}),
		);
		await page.goto(
			`/auth/github?${new URLSearchParams({ code: "code", state })}`,
		);

		await expect(page.getByRole("alert")).toHaveText("Sign-in failed");
		expect(await hint(page)).toBeNull();
		await page.getByRole("link", { name: "Back to sign in" }).click();
		await expect(page).toHaveURL(`/auth/login?authorization=${uuid}`);
	});
});

test.describe("accessibility", () => {
	// Kills contrast, names, and roles that fail axe in either theme.
	for (const [who, storageState, ready] of [
		["signed in", signedIn(seed.member), (page: Page) => approve(page)],
		["signed out", signedOut, keyField],
	] as const) {
		test.describe(who, () => {
			test.use({ storageState });

			test(`the consent page ${who} passes axe in both themes`, async ({
				allowErrors,
				page,
			}) => {
				if (storageState === signedOut) {
					allowErrors(/^401 GET \/api\/v0\/auth\/session$/);
				}
				const { uuid } = await connect(page);
				await axeInBothThemes(page, `${CONSENT}?request=${uuid}`, () =>
					expect(ready(page)).toBeVisible(),
				);
			});
		});
	}
});

test.describe("Bencher CLI", () => {
	test.use({ storageState: signedIn(seed.member) });

	const CODE_PAGE = "/auth/cli";
	const cliUrl = () =>
		`${seed.api_url}/oauth/authorize?${new URLSearchParams({
			response_type: "code",
			client_id: "bencher_cli",
			redirect_uri: `${seed.console_url}${CODE_PAGE}`,
			code_challenge: CHALLENGE,
			code_challenge_method: "S256",
			state: randomUUID(),
			device: "ada-macbook",
		})}`;

	// Kills the CLI drawn as an outside app or without its device, a code page
	// that keeps the code in its address, and a Copy that copies anything but
	// the code.
	test("approving shows the code to paste, and Copy copies it", async ({
		page,
		context,
	}) => {
		await context.grantPermissions(["clipboard-read", "clipboard-write"]);
		await page.goto(cliUrl());
		await expect(heading(page)).toHaveText("Connect Bencher CLI");
		await expect(main(page)).toContainText(/device\s*ada-macbook/);
		await expect(main(page)).toContainText("Act as you, without server admin");
		await expect(main(page)).toContainText(/returns to\s*this computer/);
		await signedInAs(page, seed.member.user.email);
		await approve(page).click();

		await expect(page).toHaveURL((url) => url.pathname === CODE_PAGE);
		await expect(heading(page)).toHaveText("CLI code");
		expect(new URL(page.url()).search).toBe("");
		const code = main(page).getByText(/^bencher_code_/);
		await expect(code).toBeVisible();
		await page.getByRole("button", { name: "Copy the code" }).click();
		await expect(
			page.getByRole("button", { name: "Copied the code" }),
		).toHaveText("Copied");
		expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(
			await code.textContent(),
		);
	});

	/** The verifier of `CHALLENGE`, which the CLI keeps. */
	const VERIFIER = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
	/** A page of a reader of the test's own, whose setup leaves the others' accounts alone. */
	const ownPage = async (
		newContext: (options: {
			storageState: ReturnType<typeof signedIn>;
		}) => Promise<BrowserContext>,
	) =>
		(
			await newContext({ storageState: signedIn(await createReader()) })
		).newPage();

	/** Open the page of a setup, as `bencher init` asks for one, and choose a public project. */
	const setUp = async (page: Page, redirectUri: string) => {
		const setup = {
			repositories: [
				{
					repository: "https://gitlab.com/acme/widgets",
					remotes: ["origin"],
				},
			],
			name: `widgets-${randomUUID().slice(0, 8)}`,
			workflow_projects: [],
		};
		await page.goto(
			`${cliUrl()}&${new URLSearchParams({ setup: JSON.stringify(setup) })}`.replace(
				encodeURIComponent(`${seed.console_url}${CODE_PAGE}`),
				encodeURIComponent(redirectUri),
			),
		);
		await expect(heading(page)).toHaveText("Set up Bencher");
		await expect(main(page)).toContainText("gitlab.com/acme/widgets");
		// The server reads no visibility of a repository on another host.
		await expect(main(page)).toContainText("visibility unknown");
		await page.getByRole("radio", { name: "Public", exact: true }).check();
		return new URL(page.url()).searchParams.get("request") ?? "";
	};

	// A fresh sign-in gives the session a new cookie. Kills an approval that has to
	// be pressed again after it, one that goes out with the old cookie, and
	// another tab of the setup that signs the person out for a request on its way.
	test("a setup asks an old sign-in to sign in again, and the same press goes through", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(
			/^403 POST \/api\/v0\/oauth\/authorizations\/[^/]+$/,
			/^401 GET \/api\/v0\/oauth\/authorizations\/[^/]+\/setup$/,
		);
		const reader = await signUp();
		provedAgo(reader.session, 60 * 60);
		const context = await newContext({ storageState: signedIn(reader) });
		const page = await context.newPage();
		const uuid = await setUp(page, LOOPBACK);

		// The other tab's request leaves with the old cookie, and the API answers it
		// only once the proof has replaced that.
		const tab = await context.newPage();
		let prove = () => {};
		const proved = new Promise<void>((resolve) => {
			prove = resolve;
		});
		let overtaken = 0;
		const options = `/v0/oauth/authorizations/${uuid}/setup`;
		await tab.route(
			`${RELAY}${options}`,
			async (route) => {
				overtaken += 1;
				await proved;
				const { status, data } = await fromConsole<unknown>("GET", options, {
					cookie: [SESSION_COOKIE, reader.session],
				});
				expect(status).toBe(401);
				await route.fulfill({ status, json: data });
			},
			{ times: 1 },
		);
		await tab.goto(`${CONSENT}?request=${uuid}`);
		await expect.poll(() => overtaken).toBe(1);

		const mark = mailMark();
		await approve(page).click();
		const again = page.getByRole("dialog", { name: "Sign in again" });
		await again.getByRole("button", { name: "Email a code" }).click();
		const { code } = await mailedSignIn(reader.user.email, mark);
		await typeCode(page, code);
		await expect(again).toBeHidden();
		await expect(main(page)).toContainText("bencher init --host");
		prove();

		// The tab goes on as the same person.
		await expect(main(tab)).toContainText(reader.user.email);
		expect(await sessionOf(context)).not.toBe(reader.session);
		expect((await inSession(reader, "GET", "/v0/auth/session")).status).toBe(
			401,
		);
	});

	// Kills a setup's code page that keeps the code in its address, that a reload
	// leaves with no way to another one, whose command names no server, or that
	// waits on after the CLI used the code.
	test("a setup's code page has the whole command, also after a reload", async ({
		allowErrors,
		newContext,
		request,
	}) => {
		const page = await ownPage(newContext);
		// The setup page, which a later change adds.
		allowErrors(/^404 GET \/console\/setup\?request=/);
		const codePage = `${seed.console_url}${CODE_PAGE}`;
		const uuid = await setUp(page, codePage);
		await approve(page).click();
		await expect(main(page)).toContainText("bencher init --host");
		const code = /bencher_code_[A-Za-z0-9]{30}/.exec(
			(await main(page).textContent()) ?? "",
		);
		// The API takes this console's own address for a CLI's, since both are on
		// loopback, so the page keeps the code. Any other console sends it here.
		await page.goto(
			`${CODE_PAGE}?${new URLSearchParams({ code: code?.[0] ?? "", state: "s7a7e", request: uuid })}`,
		);

		await expect(page).toHaveURL(`${CODE_PAGE}?request=${uuid}`);
		const command = main(page).getByText(
			`bencher init --host ${seed.api_url} --code bencher_code_`,
		);
		await expect(command).toBeVisible();
		await expect(main(page)).toContainText("Code for ada-macbook");
		await expect(main(page)).toContainText(/Expires in\s*4:\d\d/);
		const first = await command.textContent();

		await page.reload();
		await expect(main(page)).toContainText("Hidden");
		await page.getByRole("button", { name: "Show code" }).click();
		await expect(command).toBeVisible();
		const second = (await command.textContent()) ?? "";
		expect(second).not.toBe(first);

		const token = await request.post(`${seed.api_url}/oauth/token`, {
			form: {
				grant_type: "authorization_code",
				client_id: "bencher_cli",
				redirect_uri: codePage,
				code: second.split(" ").at(-1) ?? "",
				code_verifier: VERIFIER,
			},
		});
		expect(token.status()).toBe(200);
		await expect(page).toHaveURL(`/console/setup?request=${uuid}`);
	});

	// Kills a code page whose error reports carry the code of its address, one that
	// the page makes later, or the request that makes one.
	test("a setup's code page keeps its codes and its request out of error reports", async ({
		newContext,
	}) => {
		const page = await ownPage(newContext);
		const uuid = await setUp(page, `${seed.console_url}${CODE_PAGE}`);
		const first = `bencher_code_${"b".repeat(30)}`;
		const later = `bencher_code_${"c".repeat(30)}`;
		await page.goto(
			`${CODE_PAGE}?${new URLSearchParams({ code: first, state: "s7a7e", request: uuid })}`,
		);
		await expect(heading(page)).toHaveText("Set up Bencher");
		const filtered = await reported(page, {
			message: `bencher init --code ${first}`,
			breadcrumbs: [
				{ category: "console", data: { arguments: [later] } },
				{
					category: "fetch",
					data: { url: `/v0/oauth/authorizations/${uuid}/code` },
				},
			],
		});
		for (const secret of [first, later, uuid]) {
			expect(filtered).not.toContain(secret);
		}
	});

	// Kills a page that stays empty when the setup's own script does not load, one
	// whose Try again brings nothing, and a code in hand that is then lost.
	test("a setup whose script does not load has a way on", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/Failed to load resource/);
		const page = await ownPage(newContext);
		const uuid = await setUp(page, LOOPBACK);
		const script = /\/(SetupPage|CodePage)\.[^/]*\.js/;
		await page.route(script, (route) => route.abort());
		const code = `bencher_code_${"b".repeat(30)}`;
		await page.goto(
			`${CODE_PAGE}?${new URLSearchParams({ code, state: "s7a7e", request: uuid })}`,
		);
		await expect(main(page)).toContainText(code);

		// A reload has no code, and goes to the page that makes another one.
		await page.reload();
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		await expect(heading(page)).toHaveText("Set up Bencher");
		await expect(page.getByRole("alert")).toHaveText(
			"Bencher could not be reached. Try again.",
		);
		await page.unroute(script);
		await page.getByRole("button", { name: "Try again" }).click();
		await expect(main(page)).toContainText("gitlab.com/acme/widgets");
		await expect(approve(page)).toBeVisible();
	});

	// Kills a person back from Stripe who is told to go back to an app, because
	// the request did not load at once.
	test("a return from a checkout can try again", async ({
		allowErrors,
		newContext,
	}) => {
		allowErrors(/503/);
		const page = await ownPage(newContext);
		const uuid = await setUp(page, LOOPBACK);
		const view = new RegExp(`/oauth/authorizations/${uuid}$`);
		await page.route(view, (route) =>
			route.fulfill({ status: 503, body: "<h1>Bad gateway</h1>" }),
		);
		await page.goto(`${CONSENT}?request=${uuid}&checkout=cs_test_1`);
		await expect(heading(page)).toHaveText("Set up Bencher");
		await expect(page.getByRole("alert")).toHaveText(
			"Bencher could not be reached. Try again.",
		);
		await page.unroute(view);
		await page.getByRole("button", { name: "Try again" }).click();
		await expect(main(page)).toContainText("gitlab.com/acme/widgets");
		await expect(heading(page)).toBeFocused();
	});

	// Kills a plain sign-in of the CLI that is told as answered, at the address of
	// a setup's code page and at the one that Stripe sends a person back to.
	test("a request with no setup opens on its own page", async ({
		allowErrors,
		page,
	}) => {
		allowErrors(/503/);
		await page.goto(cliUrl());
		await expect(heading(page)).toHaveText("Connect Bencher CLI");
		const uuid = new URL(page.url()).searchParams.get("request") ?? "";

		await page.goto(`${CODE_PAGE}?request=${uuid}`);
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		await expect(approve(page)).toBeVisible();

		await page.route(
			new RegExp(`/oauth/authorizations/${uuid}$`),
			(route) => route.fulfill({ status: 503, body: "Bad gateway" }),
			{ times: 1 },
		);
		await page.goto(`${CONSENT}?request=${uuid}&checkout=cs_test_1`);
		await expect(page).toHaveURL(`${CONSENT}?request=${uuid}`);
		await expect(heading(page)).toHaveText("Connect Bencher CLI");
		await expect(approve(page)).toBeVisible();
	});

	// Kills a browser sent to a CLI that does not listen, and a page that waits on
	// once it does.
	test("a setup waits for a CLI that listens", async ({
		newContext,
		request,
	}) => {
		const page = await ownPage(newContext);
		await page.route(`${new URL(LOOPBACK).origin}/**`, (route) =>
			route.fulfill({ contentType: "text/plain", body: "Connected" }),
		);
		const uuid = await setUp(page, LOOPBACK);
		await approve(page).click();
		await expect(main(page)).toContainText("bencher init --host");

		// The page asks for the request every 2 seconds, and then for a new code.
		const code = page.waitForRequest(/\/code$/);
		const listener = await request.put(
			`${seed.api_url}/v0/oauth/authorizations/${uuid}/listener`,
			{ data: { seconds: 60 } },
		);
		expect(listener.ok()).toBe(true);
		await code;
		const query = await arrived(page, LOOPBACK);
		expect(query.get("code")).toMatch(/^bencher_code_[A-Za-z0-9]{30}$/);
	});

	// Kills contrast, names, and roles on the code page that fail axe in either
	// theme.
	test("the code page passes axe in both themes", async ({ page }) => {
		await axeInBothThemes(
			page,
			CODE_PAGE,
			() =>
				expect(
					page.getByRole("button", { name: "Copy the code" }),
				).toBeVisible(),
			async () => {
				await page.goto(cliUrl());
				await approve(page).click();
				await expect(page).toHaveURL((url) => url.pathname === CODE_PAGE);
			},
		);
	});
});
