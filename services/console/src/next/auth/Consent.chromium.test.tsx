import "./page.css";
import { render } from "solid-js/web";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { Credential, Refusal } from "../../components/auth/authorize/consent";
import {
	type JsonOAuthAuthorization,
	type JsonSession,
	OAuthScope,
	SessionMethod,
} from "../../types/bencher";
import Consent, {
	type Answer,
	type ConsentEffects,
	consentEffects,
} from "./Consent";
import { authorizationOf, optionsOf } from "./setup/testing";

const UUID = "0b5c4f6e-2a1d-4c3b-9e8f-7a6b5c4d3e2f";
const EMAIL = "ada@example.com";
const TO = "https://client.example/callback?code=bencher_code_x";

const AUTHORIZATION: JsonOAuthAuthorization = {
	uuid: UUID,
	client: {
		id: "https://client.example/oauth/client.json",
		host: "client.example",
		name: "ChatGPT",
		verified: true,
	},
	redirect: { host: "client.example", loopback: false },
	scopes: [OAuthScope.ProjectsRead],
	expiration: "2026-11-06T00:10:00Z",
};

const SESSION: JsonSession = {
	user: {
		uuid: "00000000-0000-4000-8000-000000000001",
		name: "Ada",
		slug: "ada",
		email: EMAIL,
		admin: false,
		locked: false,
	},
	method: SessionMethod.Email,
	created: "2026-11-06T00:00:00Z",
	expiration: "2027-02-04T00:00:00Z",
};

const effects = (
	session: JsonSession | undefined,
	decide: ConsentEffects["decide"] = async () => ({ to: TO }),
): ConsentEffects => ({
	view: async () => ({ authorization: AUTHORIZATION }),
	session: async () => session,
	decide: vi.fn(decide),
	signOut: vi.fn(async () => {}),
	signInAgain: vi.fn(async () => true),
	leave: vi.fn(),
});

const CLI: JsonOAuthAuthorization = {
	uuid: UUID,
	client: { id: "bencher_cli", host: "", name: "Bencher CLI", verified: true },
	device: "ada-macbook",
	redirect: { host: "127.0.0.1", loopback: true },
	scopes: [OAuthScope.User],
	expiration: "2026-11-06T00:10:00Z",
};

const ADMIN: JsonSession = {
	...SESSION,
	user: { ...SESSION.user, admin: true },
};

const cliEffects = (
	authorization: JsonOAuthAuthorization,
	session: JsonSession | undefined,
	decide?: ConsentEffects["decide"],
): ConsentEffects => ({
	...effects(session, decide),
	view: async () => ({ authorization }),
});

let dispose: (() => void) | undefined;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
});

const mount = (fx: ConsentEffects, isPaid = false) => {
	const root = document.createElement("main");
	document.body.append(root);
	dispose = render(
		() => <Consent uuid={UUID} effects={fx} isPaid={isPaid} />,
		root,
	);
};

const button = (name: string) =>
	page.getByRole("button", { name, exact: true });

// Kills a signed in reader asked for a key, an approval sent with no session,
// or one that never leaves for the app.
test("signed in, Approve answers with the session and returns to the app", async () => {
	const fx = effects(SESSION);
	mount(fx);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Connect client.example to Bencher");
	await expect.element(page.getByText(EMAIL)).toBeVisible();
	await expect
		.element(page.getByLabelText("Or approve with a user API key"))
		.not.toBeInTheDocument();
	await button("Approve").click();
	expect(fx.decide).toHaveBeenCalledExactlyOnceWith(
		UUID,
		{ approve: true },
		Credential.Session,
	);
	expect(fx.leave).toHaveBeenCalledExactlyOnceWith(TO);
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("Returning you to client.example");
});

// Kills a signed out reader offered Approve with no credential, a key sent
// anywhere but the decision, or a key sent with its spaces.
test("signed out, a pasted key approves in the decision", async () => {
	const fx = effects(undefined);
	mount(fx);
	await expect
		.element(
			page.getByRole("heading", { level: 2, name: "Sign in to approve" }),
		)
		.toBeVisible();
	await expect.element(button("Approve")).not.toBeInTheDocument();
	await expect
		.element(page.getByRole("link", { name: "Sign in" }))
		.toHaveAttribute("href", `/auth/login?authorization=${UUID}`);
	await expect
		.element(page.getByRole("link", { name: "Sign up" }))
		.toHaveAttribute("href", `/auth/signup?authorization=${UUID}`);
	const key = `bencher_user_${"a".repeat(30)}`;
	await page.getByLabelText("Or approve with a user API key").fill(` ${key} `);
	await button("Approve with key").click();
	expect(fx.decide).toHaveBeenCalledExactlyOnceWith(
		UUID,
		{ approve: true, key },
		Credential.Key,
	);
});

// Kills a Deny that needs a credential, or sends one.
for (const [who, session] of [
	["signed in", SESSION],
	["signed out", undefined],
] as const) {
	test(`${who}, Deny answers with no credential`, async () => {
		const fx = effects(session);
		mount(fx);
		await button("Deny").click();
		expect(fx.decide).toHaveBeenCalledExactlyOnceWith(
			UUID,
			{ approve: false },
			undefined,
		);
		expect(fx.leave).toHaveBeenCalledExactlyOnceWith(TO);
	});
}

// Kills a session refused at Approve left signed in, or shown as a raw error.
test("a session that ended at Approve asks to sign in again", async () => {
	mount(
		effects(
			SESSION,
			async (): Promise<Answer> => ({ refusal: Refusal.SessionEnded }),
		),
	);
	await button("Approve").click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent(
			"Your session ended. Sign in again, or approve with a user API key.",
		);
	await expect
		.element(
			page.getByRole("heading", { level: 2, name: "Sign in to approve" }),
		)
		.toHaveFocus();
	await expect.element(page.getByText(EMAIL)).not.toBeInTheDocument();
});

// Kills Use a different account that keeps the session, or the reader shown.
test("Use a different account signs out and asks to sign in", async () => {
	const fx = effects(SESSION);
	mount(fx);
	await button("Use a different account").click();
	expect(fx.signOut).toHaveBeenCalledOnce();
	await expect
		.element(
			page.getByRole("heading", { level: 2, name: "Sign in to approve" }),
		)
		.toHaveFocus();
	await expect.element(page.getByText(EMAIL)).not.toBeInTheDocument();
});

// Kills a page that keeps the hint of a session the API answers 401 for, as
// it reads the session or approves with it, and one that forgets the reader
// when only a pasted key was refused.
test("a 401 for the session forgets the reader, and one for a key does not", async () => {
	const answers: Record<string, number> = {};
	const fetch = vi.fn(async (input: RequestInfo | URL) => {
		const status = answers[String(input)] ?? 200;
		return new Response("{}", { status });
	});
	const forget = vi.fn();
	const effects = consentEffects(async () => {}, forget, fetch);
	const decision = `/api/v0/oauth/authorizations/${UUID}`;

	// Nobody said that the session ended.
	answers["/api/v0/auth/session"] = 500;
	await expect(effects.session()).rejects.toThrow("500");
	expect(forget).not.toHaveBeenCalled();

	answers["/api/v0/auth/session"] = 401;
	expect(await effects.session()).toBeUndefined();
	expect(forget).toHaveBeenCalledOnce();

	answers[decision] = 401;
	expect(
		await effects.decide(UUID, { approve: true }, Credential.Session),
	).toEqual({ refusal: Refusal.SessionEnded });
	expect(forget).toHaveBeenCalledTimes(2);

	expect(
		await effects.decide(UUID, { approve: true, key: "k" }, Credential.Key),
	).toEqual({ refusal: Refusal.KeyRefused });
	expect(forget).toHaveBeenCalledTimes(2);
});

// A fresh sign-in, in another tab, gives the session a new cookie, and refuses a
// request on its way with the old one. Kills a page that forgets the reader for
// it, and one that sends a refused key again.
test("a session refused once is asked again, and a key is not", async () => {
	const sent: string[] = [];
	const fetch = vi.fn(async (input: RequestInfo | URL) => {
		const path = String(input);
		const status = sent.includes(path) ? 200 : 401;
		sent.push(path);
		return new Response(
			JSON.stringify({ url: "http://127.0.0.1:49152/callback?code=c" }),
			{ status },
		);
	});
	const forget = vi.fn();
	const effects = consentEffects(async () => {}, forget, fetch);

	expect(await effects.session()).toBeDefined();
	expect(
		await effects.decide(UUID, { approve: true }, Credential.Session),
	).toEqual({ to: "http://127.0.0.1:49152/callback?code=c" });
	expect(forget).not.toHaveBeenCalled();

	sent.length = 0;
	expect(
		await effects.decide(UUID, { approve: true, key: "k" }, Credential.Key),
	).toEqual({ refusal: Refusal.KeyRefused });
	expect(sent).toHaveLength(1);
});

// Kills the Bencher CLI drawn as an outside app, without its device, or with
// a pasted key to approve it, which only a browser session can.
test("the Bencher CLI shows its device and approves with the session", async () => {
	const fx = cliEffects(CLI, SESSION);
	mount(fx);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Connect Bencher CLI");
	await expect.element(page.getByText("Verified")).toBeVisible();
	await expect.element(page.getByText("ada-macbook")).toBeVisible();
	await expect
		.element(page.getByText("Act as you, without server admin"))
		.toBeVisible();
	await expect.element(page.getByText("this computer")).toBeVisible();
	await expect.element(page.getByText(EMAIL)).toBeVisible();
	await button("Approve").click();
	expect(fx.decide).toHaveBeenCalledExactlyOnceWith(
		UUID,
		{ approve: true },
		Credential.Session,
	);
	expect(fx.leave).toHaveBeenCalledExactlyOnceWith(TO);
});

test("signed out, the Bencher CLI offers no pasted key", async () => {
	mount(cliEffects(CLI, undefined));
	await expect
		.element(
			page.getByRole("heading", { level: 2, name: "Sign in to approve" }),
		)
		.toBeVisible();
	await expect
		.element(page.getByLabelText("Or approve with a user API key"))
		.not.toBeInTheDocument();
	await expect.element(button("Deny")).toBeVisible();
});

// Kills an admin request a reader without server admin can approve, or one
// that reads as an ordinary grant.
test("as admin, only a server admin can approve", async () => {
	const admin = { ...CLI, scopes: [OAuthScope.Admin, OAuthScope.User] };
	mount(cliEffects(admin, SESSION));
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Connect Bencher CLI as admin");
	await expect
		.element(page.getByText("Act as you, with server admin"))
		.toBeVisible();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Not a server admin");
	await expect.element(button("Approve")).toBeDisabled();
	dispose?.();
	document.body.replaceChildren();

	const fx = cliEffects(admin, ADMIN);
	mount(fx);
	await expect.element(button("Approve")).toBeEnabled();
	await expect.element(page.getByRole("alert")).not.toBeInTheDocument();
	await button("Approve").click();
	expect(fx.decide).toHaveBeenCalledOnce();
});

// Kills a setup drawn as a plain sign-in, whose Approve the API refuses, and a
// plain sign-in that asks what a setup can be for.
test("a request with a setup shows the setup's choices", async () => {
	const asked: string[] = [];
	const stub = vi.spyOn(globalThis, "fetch").mockImplementation(async (url) => {
		asked.push(String(url));
		return Response.json(
			String(url).endsWith("/setup") ? optionsOf() : { projects: [] },
		);
	});
	mount(cliEffects(CLI, SESSION));
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Connect Bencher CLI");
	expect(asked).toEqual([]);
	dispose?.();
	document.body.replaceChildren();

	mount(cliEffects({ ...authorizationOf(), uuid: UUID }, SESSION));
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Set up Bencher");
	await expect.element(button("Approve")).toBeEnabled();
	expect(asked[0]).toBe(`/api/v0/oauth/authorizations/${UUID}/setup`);
	stub.mockRestore();
});

// Kills a person who has paid sent back to an app that they do not know, with no
// way to try again.
test("a request that did not load after a checkout is a setup's", async () => {
	let isDown = true;
	const stub = vi.spyOn(globalThis, "fetch").mockImplementation(async (url) => {
		if (isDown) {
			return Response.json({ message: "Bencher is busy" }, { status: 503 });
		}
		return Response.json(
			String(url).endsWith("/setup") ? optionsOf() : authorizationOf(),
		);
	});
	const failed = {
		...effects(SESSION),
		view: async () => ({ refusal: Refusal.Failed }),
	};
	mount(failed, true);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Set up Bencher");
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher is busy");
	isDown = false;
	await button("Try again").click();
	await expect.element(button("Approve")).toBeEnabled();
	dispose?.();
	document.body.replaceChildren();
	stub.mockRestore();

	// Kills an app's request that is told as a setup.
	mount(failed);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Connect an app to Bencher");
});

// Kills a page with nothing on it when nobody can say who reads it, and a person
// who is signed in and is asked to sign in to a setup.
test("a session that did not load leaves a request, and a setup says so", async () => {
	let isDown = true;
	const session = async () => {
		if (isDown) {
			throw new Error("The session answered 500");
		}
		return SESSION;
	};
	mount({ ...effects(undefined), session });
	await expect
		.element(page.getByRole("heading", { name: "Sign in to approve" }))
		.toBeVisible();
	dispose?.();
	document.body.replaceChildren();

	const stub = vi.spyOn(globalThis, "fetch").mockImplementation(async (url) => {
		const answer = String(url).endsWith("/setup")
			? optionsOf()
			: authorizationOf();
		return new Response(JSON.stringify(answer));
	});
	mount({ ...cliEffects(authorizationOf(), undefined), session });
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher could not be reached. Try again.");
	await expect
		.element(page.getByRole("heading", { name: "Sign in to approve" }))
		.not.toBeInTheDocument();
	isDown = false;
	await button("Try again").click();
	await expect.element(button("Approve")).toBeEnabled();
	stub.mockRestore();
});

// Kills an approval that a stale sign-in leaves refused, or that asks to sign
// in again more than once.
test("a stale sign-in signs in again, then approves", async () => {
	let answers = 0;
	const fx = cliEffects(CLI, SESSION, async (): Promise<Answer> => {
		answers += 1;
		return answers === 1 ? { refusal: Refusal.FreshSignIn } : { to: TO };
	});
	mount(fx);
	await button("Approve").click();
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("Returning you to this computer");
	expect(fx.signInAgain).toHaveBeenCalledOnce();
	expect(fx.decide).toHaveBeenCalledTimes(2);
	expect(fx.leave).toHaveBeenCalledExactlyOnceWith(TO);
});

test("a sign-in not done again leaves the approval to retry", async () => {
	const fx = cliEffects(
		CLI,
		SESSION,
		async (): Promise<Answer> => ({ refusal: Refusal.FreshSignIn }),
	);
	fx.signInAgain = vi.fn(async () => false);
	mount(fx);
	await button("Approve").click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Sign in again to approve.");
	expect(fx.decide).toHaveBeenCalledOnce();
	await expect.element(button("Approve")).toBeEnabled();
});

// Kills a refusal for a stale sign-in read as a raw failure.
test("a 403 for a stale sign-in reads as one", async () => {
	const fetch = vi.fn(
		async () =>
			new Response(JSON.stringify({ error_code: "fresh_sign_in" }), {
				status: 403,
			}),
	);
	const effects = consentEffects(async () => {}, vi.fn(), fetch);
	expect(
		await effects.decide(UUID, { approve: true }, Credential.Session),
	).toEqual({ refusal: Refusal.FreshSignIn });
});

// Kills a session that ended at the Bencher CLI's Approve told to paste a
// key, which its page never takes.
test("a session that ended at the Bencher CLI's Approve asks only to sign in", async () => {
	mount(
		cliEffects(
			CLI,
			SESSION,
			async (): Promise<Answer> => ({ refusal: Refusal.SessionEnded }),
		),
	);
	await button("Approve").click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Your session ended. Sign in again.");
	await expect
		.element(page.getByRole("alert"))
		.not.toHaveTextContent("user API key");
});

// Kills a Deny of the Bencher CLI's request bound for the code page that
// sends the browser there, where only a code belongs, a Console on localhost
// included, whose code page the API calls a loopback redirect, and one bound
// for the CLI's own listener that does not leave for it.
test("Deny of the CLI's code page request ends here", async () => {
	const codePage = {
		...CLI,
		redirect: { host: "localhost", loopback: true },
	};
	const fx = cliEffects(
		codePage,
		SESSION,
		async (): Promise<Answer> => ({
			to: `${location.origin}/auth/cli?error=access_denied&state=s`,
		}),
	);
	mount(fx);
	await button("Deny").click();
	expect(fx.decide).toHaveBeenCalledExactlyOnceWith(
		UUID,
		{ approve: false },
		undefined,
	);
	await expect
		.element(page.getByRole("heading", { level: 1 }))
		.toHaveTextContent("Connect an app to Bencher");
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("This request to connect was already answered.");
	expect(fx.leave).not.toHaveBeenCalled();
	dispose?.();
	document.body.replaceChildren();

	const listener =
		"http://127.0.0.1:53682/callback?error=access_denied&state=s";
	const loopback = cliEffects(
		CLI,
		SESSION,
		async (): Promise<Answer> => ({ to: listener }),
	);
	mount(loopback);
	await button("Deny").click();
	expect(loopback.leave).toHaveBeenCalledExactlyOnceWith(listener);
});
