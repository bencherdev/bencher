import { afterEach, describe, expect, test, vi } from "vitest";
import { setupEffects } from "./effects";
import { ACME, REQUEST, SESSION, SITE } from "./testing";

afterEach(() => {
	vi.restoreAllMocks();
});

const PATH = `/api/v0/oauth/authorizations/${REQUEST}`;
const DATE = "Mon, 28 Dec 2026 12:00:00 GMT";

const page = {
	session: async () => SESSION,
	signOut: async () => {},
	signInAgain: async () => true,
};

/** The effects over a relay that answers `answer`, and what it was sent. */
const over = (
	answer: (url: string, init: RequestInit) => Response | Promise<Response>,
	session = page.session,
) => {
	const sent: { url: string; init: RequestInit }[] = [];
	const effects = setupEffects(REQUEST, { ...page, session }, (async (
		url: string,
		init: RequestInit,
	) => {
		sent.push({ url, init });
		return answer(url, init);
	}) as typeof fetch);
	return { effects, sent };
};
const json = (body: unknown, status = 200) =>
	new Response(JSON.stringify(body), { status, headers: { Date: DATE } });

describe("what the page asks the API", () => {
	// Kills a request that leaves out the session, that a cache may answer or a
	// referrer may name, or that goes anywhere but the setup's own endpoints.
	test("each request has the session, no cache, and no referrer", async () => {
		const { effects, sent } = over(() => json({}));
		await effects.options();
		await effects.code();
		await effects.decide({ approve: true, setup: {} });
		expect(sent.map(({ url, init }) => `${init.method} ${url}`)).toEqual([
			`GET ${PATH}/setup`,
			`POST ${PATH}/code`,
			`POST ${PATH}`,
		]);
		for (const { init } of sent) {
			expect(init).toMatchObject({
				credentials: "same-origin",
				cache: "no-store",
				referrerPolicy: "no-referrer",
			});
		}
		expect(sent[1]?.init.body).toBeUndefined();
		expect(sent[2]?.init.body).toBe('{"approve":true,"setup":{}}');
	});

	// Kills a public read or a Deny that needs a session or sends one, which
	// a session that ended would then refuse.
	test("the request's state and a Deny need no session", async () => {
		const { effects, sent } = over(() => json({}));
		await effects.view();
		await effects.decide({ approve: false });
		expect(sent.map(({ init }) => init.credentials)).toEqual(["omit", "omit"]);
	});

	// Kills a countdown that a wrong clock of the browser moves.
	test("an answer has the server's time", async () => {
		const { effects } = over(() => json({ uuid: REQUEST }));
		expect(await effects.view()).toEqual({
			ok: true,
			data: { uuid: REQUEST },
			at: Date.parse(DATE),
		});
	});

	// Kills a refusal without its code, or with the address of its docs page.
	test("a refusal has its code and its message", async () => {
		const { effects } = over(() =>
			json(
				{
					error_code: "plan_required",
					message:
						"No plan\nDocs: https://bencher.dev/docs/reference/errors/plan_required/",
				},
				402,
			),
		);
		expect(await effects.code()).toEqual({
			ok: false,
			status: 402,
			code: "plan_required",
			message: "No plan",
		});
	});

	test("no answer is a refusal with no status", async () => {
		const { effects } = over(() => Promise.reject(new TypeError("offline")));
		expect(await effects.options()).toEqual({ ok: false });
	});

	// A fresh sign-in, here or in another tab, gives the session a new cookie, and
	// refuses a request on its way with the old one. Kills a page that signs the
	// person out for it, an approval that is then lost, and a request with no
	// session that is sent twice.
	test("a request that a fresh sign-in overtook goes again, once", async () => {
		const session = vi.fn(async () => SESSION);
		const overtaken = () => {
			const seen = new Set<string>();
			return over((url, { method }) => {
				const request = `${method} ${url}`;
				const isFirst = !seen.has(request);
				seen.add(request);
				return isFirst ? json({}, 401) : json({ url: "to" });
			}, session);
		};
		const { effects, sent } = overtaken();
		const setup = { project: SITE };
		for (const reply of [
			await effects.options(),
			await effects.decide({ approve: true, setup }),
			await effects.code(),
		]) {
			expect(reply).toMatchObject({ ok: true, data: { url: "to" } });
		}
		expect(session).not.toHaveBeenCalled();
		const once = [
			["GET", `${PATH}/setup`, undefined],
			["POST", PATH, JSON.stringify({ approve: true, setup })],
			["POST", `${PATH}/code`, undefined],
		];
		expect(sent.map(({ url, init }) => [init.method, url, init.body])).toEqual(
			once.flatMap((request) => [request, request]),
		);

		const bare = overtaken();
		expect(await bare.effects.view()).toMatchObject({ ok: false, status: 401 });
		expect(bare.sent).toHaveLength(1);
	});

	// Kills a hint of a reader whose session ended, which the console then
	// opens for them.
	test("a session that ended is asked for again, so its reader is forgotten", async () => {
		const session = vi.fn(async () => SESSION);
		const { effects } = over(() => json({}, 401), session);
		await effects.options();
		expect(session).toHaveBeenCalledOnce();
	});

	// Kills an ended session that reads as no answer, because it was not read
	// again.
	test("a session that ended is told as that, also when it did not load again", async () => {
		const session = () => Promise.reject(new Error("offline"));
		const { effects } = over(() => json({}, 401), session);
		expect(await effects.options()).toMatchObject({ ok: false, status: 401 });
	});
});

describe("a project that the checkout does not lead to", () => {
	const LINKED = "https://github.com/acme/site";
	const GIVEN = "https://github.com/acme/other";
	const project = (link?: string) =>
		json({
			project: { visibility: "private" },
			...(link === undefined ? {} : { github_repository_url: link }),
		});
	const facts = (
		found: Response,
		ci: Response,
		setup = json({ error_code: "project_setup_not_found" }, 404),
	) => {
		const { effects, sent } = over((url) =>
			url.endsWith("/ci") ? ci : url.endsWith("/setup") ? setup : found,
		);
		return { asked: effects.facts(SITE), sent };
	};

	// Kills a project whose CI access, or whose link, nobody hears of.
	test("the access holds it, and then the link", async () => {
		const { asked, sent } = facts(
			project(LINKED),
			json({ access: { url: GIVEN } }),
		);
		expect(await asked).toMatchObject({
			ok: true,
			data: { visibility: "private", holder: GIVEN },
		});
		expect(sent.map(({ url }) => url)).toEqual([
			`/api/v0/console/projects/${SITE}`,
			`/api/v0/projects/${SITE}/ci`,
			`/api/v0/projects/${SITE}/setup`,
		]);
		for (const over of [
			{ ended: "2026-12-01T00:00:00Z" },
			{ expiration: "2026-12-28T11:59:59Z" },
		]) {
			const { asked } = facts(
				project(LINKED),
				json({ access: { url: GIVEN, ...over } }),
			);
			expect(await asked).toMatchObject({ data: { holder: LINKED } });
		}
		const waiting = facts(
			project(),
			json({ access: { url: GIVEN, expiration: "2026-12-28T12:00:01Z" } }),
		);
		expect(await waiting.asked).toMatchObject({ data: { holder: GIVEN } });
		const free = facts(project(), json({}));
		expect(await free.asked).toMatchObject({
			data: {
				visibility: "private",
				holder: undefined,
				repository: undefined,
			},
		});
	});

	// Kills a setup for another repository that nobody hears of before the
	// approval moves it, and one told as the holder, which no approval moves.
	test("a setup names the repository of a project that nothing holds", async () => {
		const SETUP = "https://gitlab.com/acme/site";
		const setup = () => json({ repository: SETUP });
		expect(await facts(project(), json({}), setup()).asked).toMatchObject({
			ok: true,
			data: { holder: undefined, repository: SETUP },
		});
		expect(await facts(project(LINKED), json({}), setup()).asked).toMatchObject(
			{ data: { holder: LINKED, repository: LINKED } },
		);
		const bare = await facts(project(), json({}), json({})).asked;
		expect(bare).toMatchObject({ ok: true, data: { repository: undefined } });
	});

	// Kills a part of the facts told as all of them.
	test("any refusal is the answer", async () => {
		for (const [found, ci, setup, status] of [
			[json({}, 404), json({}), json({}), 404],
			[project(), json({}, 403), json({}), 403],
			[project(), json({}), json({}, 503), 503],
		] as const) {
			expect(await facts(found, ci, setup).asked).toMatchObject({
				ok: false,
				status,
			});
		}
	});
});

describe("where the browser goes", () => {
	// Kills Back from a CLI that has stopped that finds no code, and Back from
	// the setup page that goes there again.
	test("Back comes back from the CLI, and not from the setup page", () => {
		const went: string[] = [];
		vi.stubGlobal("location", {
			assign: (to: string) => went.push(`assign ${to}`),
			replace: (to: string) => went.push(`replace ${to}`),
		});
		const { effects } = over(() => json({}));
		effects.leave("http://127.0.0.1:53682/callback");
		effects.replace("/console/setup");
		expect(went).toEqual([
			"assign http://127.0.0.1:53682/callback",
			"replace /console/setup",
		]);
		vi.unstubAllGlobals();
	});
});

describe("the record of a payment", () => {
	const CHECKOUT = {
		session: "cs_test_1",
		organization: ACME,
		paid: true,
		recorded: false,
	};

	// Kills a second way to record a plan beside Billing's, and a plan that
	// somebody recorded first told as a failure.
	test("the session goes to the organization's plan", async () => {
		const { effects, sent } = over(() => json({}));
		expect(await effects.record(CHECKOUT)).toBeUndefined();
		expect(sent.map(({ url, init }) => [init.method, url, init.body])).toEqual([
			[
				"POST",
				`/api/v0/organizations/${ACME}/plan`,
				'{"checkout":"cs_test_1"}',
			],
		]);
		const recorded = over(() =>
			json({ message: "Organization already has a plan" }, 409),
		);
		expect(await recorded.effects.record(CHECKOUT)).toBeUndefined();
	});

	test("a failure says why", async () => {
		const refused = over(() => json({ message: "Stripe is busy" }, 503));
		expect(await refused.effects.record(CHECKOUT)).toBe("Stripe is busy");
		const offline = over(() => Promise.reject(new TypeError("offline")));
		expect(await offline.effects.record(CHECKOUT)).toBe(
			"Bencher could not be reached. Try again.",
		);
	});
});
