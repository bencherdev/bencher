import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { Agent } from "node:http";
import { DatabaseSync } from "node:sqlite";
import {
	type BrowserContext,
	type BrowserContextOptions,
	type Locator,
	test as base,
	expect,
	type Page,
	type Request,
} from "@playwright/test";
import type { JsonUser } from "../src/types/bencher";
import { whileBusy } from "./busy";
import { strayToApi } from "./origin";

interface SeedProject {
	uuid: string;
	name: string;
	slug: string;
}

/** A reader the suite signs in as: a real session for the browser, and a user key for the suite's own requests. */
export interface Reader {
	user: JsonUser;
	/** The value of the session cookie a sign-in by email set. */
	session: string;
	key: string;
}

/** What `cargo test-console e2e` seeded the API with. */
export interface Seed {
	api_url: string;
	console_url: string;
	/** A second console, whose relay secret is not the API's, and which reaches the API only through `INTERNAL_API_URL`. */
	wrong_secret_console_url: string;
	/** The API's log, which holds every email it sends. */
	api_log: string;
	/** The API's database, where the suite sets when a session last proved its reader. */
	db: string;
	/** The API's token issuer and key, which sign the unsubscribe links the suite makes. */
	token_issuer: string;
	token_key: string;
	now: string;
	admin: Reader;
	member: Reader;
	/** A member of nothing. */
	outsider: Reader;
	organization: SeedProject;
	projects: {
		hashbrown: SeedProject;
		/** Version 0, with runs that send bounds, a bare threshold with one alert, and a classic pin. */
		version_zero: SeedProject;
		empty: SeedProject;
		private: SeedProject;
		/** Runs of three iterations on one line, the newest raising an alert on its second, and a pin of its latency and a formula. */
		iterations: SeedProject;
		/** Runner jobs that wait, run, failed, and were canceled, and one finished run. */
		runner: SeedProject;
		/** Each with one run that alerted and still runs, which a test adds an alerting report to: one per repeat. */
		held: SeedProject[];
	};
	/** A version 1 project whose jobs took profiles: its reports by what they compare theirs with, and its changepoints. */
	profiles: {
		project: SeedProject;
		/** The first of `main`, with no earlier profile. */
		first: string;
		/** Against its start point on `main`, with 200 lines and files of the job's own. */
		change: string;
		/** On `release`, with a profile that was evicted. */
		evicted: string;
		/** The next on `release`, whose base is the evicted one. */
		evicted_base: string;
		/** On lines of `nightly`, whose latency steps, by the profiles around their steps. */
		changepoints: {
			/** Of versions 1 and 2, one on each side. */
			both: string;
			/** The same, dismissed. */
			dismissed: string;
			/** One before, and none from the step to the next one. */
			before: string;
			/** None before the branch's first version, and one after. */
			after: string;
			/** One before, and an evicted one after. */
			evicted: string;
		};
	};
	/** The admin's version 1 project with the newest report, in an organization no test changes. */
	admin_newest: SeedProject;
	last_main_hash: string;
	split_hash: string;
	/** The short form of the newest version 0 run's hash. */
	version_zero_hash: string;
	/** The runner project's run whose jobs run and wait, one report landed. */
	jobs_hash: string;
	held_hash: string;
}

const seedPath = process.env.BENCHER_E2E_SEED;
if (!seedPath) {
	throw new Error("Run the end-to-end suite with `cargo test-console e2e`");
}
export const seed: Seed = JSON.parse(readFileSync(seedPath, "utf8"));

/** Where the browser reaches the API: the console's own relay. */
export const RELAY = `${seed.console_url}/api`;

/** The reader hint, which names who signed in and authenticates nothing. */
export const READER_KEY = "BENCHER_READER";
export const SESSION_COOKIE = "__Host-bencher_session";
export const THEME_KEY = "BENCHER_THEME";
export const VERSION_KEY = "BENCHER_BMF_VERSIONS";
export const SHELL_KEY = "BENCHER_CONSOLE_SHELL";
export const ORGANIZATION_KEY = "BENCHER_ORGANIZATION";

type StorageState = {
	cookies: {
		name: string;
		value: string;
		domain: string;
		path: string;
		expires: number;
		httpOnly: boolean;
		secure: boolean;
		sameSite: "Strict";
	}[];
	origins: {
		origin: string;
		localStorage: { name: string; value: string }[];
	}[];
};

/** The session cookie, as the API sets it for the suite's console. */
export const sessionCookie = (session: string) => ({
	name: SESSION_COOKIE,
	value: session,
	domain: new URL(seed.console_url).hostname,
	path: "/",
	expires: -1,
	httpOnly: true,
	secure: true,
	sameSite: "Strict" as const,
});

/** What the console keeps of a reader in the browser: who they are, and nothing that signs in. */
export const hintOf = ({ user }: Pick<Reader, "user">) =>
	JSON.stringify({
		uuid: user.uuid,
		slug: user.slug,
		name: user.name,
		...(user.admin ? { admin: true } : {}),
	});

/** A browser signed in as `reader`, with its session cookie and its hint, plus any other entries. */
export const signedIn = (
	reader: Reader,
	extra: Record<string, string> = {},
): StorageState => ({
	cookies: [sessionCookie(reader.session)],
	origins: [
		{
			origin: seed.console_url,
			localStorage: [
				{ name: READER_KEY, value: hintOf(reader) },
				...Object.entries(extra).map(([name, value]) => ({ name, value })),
			],
		},
	],
});

export const signedOut: StorageState = { cookies: [], origins: [] };

/** Makes each page refuse its storage, as a browser that blocks a site's data does: reading it throws. */
export const blockStorage = (page: Page) =>
	page.addInitScript(() => {
		for (const name of ["localStorage", "sessionStorage"]) {
			Object.defineProperty(window, name, {
				get() {
					throw new DOMException("denied", "SecurityError");
				},
			});
		}
	});

/** `reader` with a session cookie the API never began, as a browser holds one after its session ends. */
export const ended = (reader: Reader): Reader => ({
	...reader,
	session: Buffer.alloc(32, 0xfb).toString("base64url"),
});

/** Sign in, carrying `back` as the page it returns to. */
export const logInTo = (back: string) =>
	`/auth/login?${new URLSearchParams({ back: Buffer.from(back).toString("base64") })}`;

export const consolePath = (slug: string, tab = "") =>
	`/console/projects/${slug}/${tab}`;

/**
 * Set when the session `session` names last proved its reader, `seconds` ago,
 * as the API records a sign-in: the suite's own clock for the window that
 * guards the sensitive actions, which no request can turn back. Only a test's
 * own reader ages, since the seeded readers' sessions serve every worker at
 * once.
 */
export const provedAgo = (session: string, seconds: number) => {
	if (seeded().includes(session)) {
		throw new Error(
			"A seeded reader's session serves every test: age a reader of the test's own",
		);
	}
	setProved(session, seconds);
};

const seeded = () =>
	[seed.admin, seed.member, seed.outsider].map(({ session }) => session);

const setProved = (session: string, seconds: number) =>
	write(
		"UPDATE session SET proved = ? WHERE token_hash = ?",
		Math.floor(Date.now() / 1_000) - seconds,
		createHash("sha256").update(session).digest("hex"),
	);

/**
 * Link the GitHub account `handle` to `reader`, as a sign-in with GitHub does,
 * which the suite's API cannot reach.
 */
export const linkGitHub = (reader: Pick<Reader, "user">, handle: string) =>
	write(
		`INSERT INTO provider_pin (user_id, provider, account_id, handle, created)
			SELECT id, 0, uuid, ?, 0 FROM user WHERE uuid = ?`,
		handle,
		reader.user.uuid,
	);

/** Write to the API's database what no request can. */
const write = (sql: string, ...values: (string | number)[]) => {
	const db = new DatabaseSync(seed.db);
	try {
		db.exec("PRAGMA busy_timeout = 10000");
		// The database is thrown away after the run, and a sync holds its write lock.
		db.exec("PRAGMA synchronous = OFF");
		const statement = db.prepare(sql);
		whileBusy(() => statement.run(...values));
	} finally {
		db.close();
	}
};

// A server that stalls past its limit on idle connections closes them once it goes on, with any
// request that came meanwhile unread. Chromium sends such a request again by itself; Node does not,
// so none of Playwright's own requests (`request`, `page.request`, `route.fetch`) uses a connection twice.
Agent.prototype.keepSocketAlive = () => false;

export const test = base.extend<{
	freezeClock: boolean;
	/** The seeded readers signed in moments ago, as every test but the fresh sign-in's assumes. */
	seedProved: undefined;
	otherSites: undefined;
	frozenClock: undefined;
	trackedRequests: undefined;
	/** Every request a page sent off its console's origin. */
	strays: string[];
	/** Every request a page sent with an `Authorization` header. */
	authorized: string[];
	/** Every uncaught error, console error, and 4xx or 5xx response from the console or the API. */
	pageErrors: PageErrors;
	/** Allows the errors a test expects, each matched against its line in `pageErrors`. */
	allowErrors: (...patterns: RegExp[]) => void;
	/** A browser of its own, at the same date as the test's. */
	newContext: (options?: BrowserContextOptions) => Promise<BrowserContext>;
}>({
	freezeClock: [true, { option: true }],
	// The suite runs longer than the 10 minutes a sign-in lets a session make a key or delete,
	// so each test starts with the seeded sessions proved now.
	seedProved: [
		async ({ browserName: _ }, use) => {
			for (const session of seeded()) {
				setProved(session, 0);
			}
			await use(undefined);
		},
		{ auto: true },
	],
	// A page's load waits for the files it takes from other sites, so without this a test would
	// fail while one of them does not answer.
	otherSites: [
		async ({ context }, use) => {
			await answerOtherSites(context);
			await use(undefined);
		},
		{ auto: true },
	],
	// Only the date is frozen, never the timers. Playwright's clock fakes the
	// timers of every frame, each counting its own ids, so a timer set through
	// a sandbox frame (as Sentry does) and cleared through the page clears the
	// page's own timer of that id, such as the cache's next save.
	// Frozen for the whole context, so a second page of the test's sees the seed's date too.
	frozenClock: [
		async ({ context, freezeClock }, use) => {
			if (freezeClock) {
				await context.addInitScript(freezeDate, Date.parse(seed.now));
			}
			await use(undefined);
		},
		{ auto: true },
	],
	// Counted from each page's start, so `settle` sees a request already in flight when it is called.
	trackedRequests: [
		async ({ context }, use) => {
			trackPages(context);
			await use(undefined);
		},
		{ auto: true },
	],
	// Kills a page that reads the API anywhere but through the relay on its own origin.
	strays: [
		async ({ context }, use) => {
			const strays: string[] = [];
			watchOrigin(context, strays);
			await use(strays);
			expect(strays, "requests that left the console's origin").toEqual([]);
		},
		{ auto: true },
	],
	// Kills a page that sends a credential of its own: the session rides in its cookie alone.
	authorized: [
		async ({ context }, use) => {
			const authorized: string[] = [];
			watchAuthorization(context, authorized);
			await use(authorized);
			expect(
				authorized,
				"requests that carried an Authorization header",
			).toEqual([]);
		},
		{ auto: true },
	],
	// Kills a page that throws, logs an error, or gets a 4xx or 5xx from the
	// console or the API, unless the test allows that error by name.
	pageErrors: [
		async ({ context }, use) => {
			const errors = new PageErrors();
			errors.watch(context);
			await use(errors);
			expect(
				errors.unexpected(),
				"page errors, console errors, and error responses",
			).toEqual([]);
		},
		{ auto: true },
	],
	allowErrors: async ({ pageErrors }, use) => {
		await use((...patterns) => pageErrors.allow(patterns));
	},
	newContext: async (
		{ browser, freezeClock, strays, authorized, pageErrors },
		use,
	) => {
		const contexts: BrowserContext[] = [];
		await use(async (options) => {
			const context = await browser.newContext(options);
			contexts.push(context);
			await answerOtherSites(context);
			trackPages(context);
			watchOrigin(context, strays);
			watchAuthorization(context, authorized);
			pageErrors.watch(context);
			if (freezeClock) {
				await context.addInitScript(freezeDate, Date.parse(seed.now));
			}
			return context;
		});
		await Promise.all(contexts.map((context) => context.close()));
	},
});

/** Cloudflare's Turnstile script, as the auth pages load it. */
export const TURNSTILE = "https://challenges.cloudflare.com/turnstile/**";
/** Set in a page, the suite's Turnstile refuses every check. */
export const TURNSTILE_REFUSES = "BENCHER_E2E_TURNSTILE_REFUSES";

const OTHER_SITES = /^https?:\/\/(?!(127\.0\.0\.1|localhost)[:/])/;

/**
 * Refuses every request to another site at once, but for the script of Cloudflare's Turnstile. The
 * console asks that for a token, as Bencher Cloud's does; the suite answers in its place, refusing
 * where a test sets `TURNSTILE_REFUSES`. A test's own route goes before both.
 */
const answerOtherSites = async (context: BrowserContext) => {
	await context.route(OTHER_SITES, (route) => route.abort());
	await context.route(TURNSTILE, (route) =>
		route.fulfill({
			contentType: "text/javascript",
			body: `window.turnstile = {
	drawn: 0,
	widgets: {},
	render(container, options) {
		this.drawn += 1;
		const id = String(this.drawn);
		this.widgets[id] = options;
		return id;
	},
	execute(id) {
		const options = this.widgets[id];
		setTimeout(() =>
			window[${JSON.stringify(TURNSTILE_REFUSES)}]
				? options["error-callback"]()
				: options.callback("e2e-turnstile-token-" + id),
		);
	},
	remove(id) {
		delete this.widgets[id];
	},
};`,
		}),
	);
};

/** Runs in the page: the current time is `now`, and every other date is itself. */
const freezeDate = (now: number) => {
	const RealDate = Date;
	globalThis.Date = new Proxy(RealDate, {
		construct: (target, args, newTarget) =>
			Reflect.construct(target, args.length > 0 ? args : [now], newTarget),
		apply: () => new RealDate(now).toString(),
		get: (target, property, receiver) =>
			property === "now" ? () => now : Reflect.get(target, property, receiver),
	});
};

export { expect };

const CONSOLES = new Set(
	[seed.console_url, seed.wrong_secret_console_url].map(
		(url) => new URL(url).origin,
	),
);
const API_ORIGIN = new URL(seed.api_url).origin;
/** Requests a page makes from script, which a strict `connect-src 'self'` covers. */
const CONNECT = new Set(["fetch", "xhr", "eventsource", "websocket"]);
/** The suite's Sentry DSN, where a console page sends what is not the API's. */
const SENTRY = "http://127.0.0.1:9";

/**
 * Records every request a page in `context` sends to the API's own origin,
 * but for an outside app sending the browser's top frame to the API's OAuth
 * pages, and every request a console page's script sends off its origin to
 * anyone but Sentry.
 */
const watchOrigin = (context: BrowserContext, strays: string[]) => {
	context.on("request", (request) => {
		const url = new URL(request.url());
		if (url.origin === API_ORIGIN) {
			if (strayToApi(url, isTopNavigation(request))) {
				strays.push(request.url());
			}
			return;
		}
		if (
			request.isNavigationRequest() ||
			!CONNECT.has(request.resourceType()) ||
			CONSOLES.has(url.origin) ||
			url.origin === SENTRY
		) {
			return;
		}
		let from: string;
		try {
			from = new URL(request.frame().url()).origin;
		} catch {
			return;
		}
		if (CONSOLES.has(from)) {
			strays.push(request.url());
		}
	});
};

/** The origins whose error responses fail a test: the consoles and the API. */
export const SERVED = new Set([...CONSOLES, API_ORIGIN]);

/**
 * Every uncaught error, `console.error`, and 4xx or 5xx response from the
 * console or the API, in each context it watches, one line each.
 */
class PageErrors {
	readonly #lines: string[] = [];
	readonly #allowed: RegExp[] = [];

	watch(context: BrowserContext) {
		context.on("weberror", (error) =>
			this.#lines.push(`uncaught ${error.error().message}`),
		);
		context.on("console", (message) => {
			// A failed load logs this too; its response is recorded on its own.
			if (
				message.type() === "error" &&
				!message.text().startsWith("Failed to load resource:")
			) {
				this.#lines.push(`console.error ${message.text()}`);
			}
		});
		context.on("response", (response) => {
			const url = new URL(response.url());
			if (response.status() >= 400 && SERVED.has(url.origin)) {
				this.#lines.push(
					`${response.status()} ${response.request().method()} ${url.pathname}${url.search}`,
				);
			}
		});
	}

	allow(patterns: RegExp[]) {
		this.#allowed.push(...patterns);
	}

	unexpected() {
		return this.#lines.filter(
			(line) => !this.#allowed.some((pattern) => pattern.test(line)),
		);
	}
}

/** Records every request a page in `context` sends with an `Authorization` header. */
const watchAuthorization = (context: BrowserContext, authorized: string[]) => {
	context.on("request", (request) => {
		if (request.headers().authorization !== undefined) {
			authorized.push(request.url());
		}
	});
};

const isTopNavigation = (request: Request) => {
	try {
		return (
			request.isNavigationRequest() && request.frame().parentFrame() === null
		);
	} catch {
		return false;
	}
};

export const tabRow = (page: Page) =>
	page.getByRole("navigation", { name: "Project" });

/** The Org / Project crumb, which opens the switcher, by the start of its name. */
export const crumb = (page: Page, name = "") =>
	page
		.getByRole("banner")
		.getByRole("button", { name: `${name}, switch project` });

/** Each page's requests in flight, and when the last one ended. */
const traffic = new WeakMap<Page, Traffic>();

interface Traffic {
	inFlight: Set<Request>;
	/** The main frame's request for a new document, until the document commits. */
	navigation?: Request;
	/** The document the main frame last left, as the referer its requests carry. */
	left?: string;
	last: number;
}

const track = (page: Page) => {
	const known = traffic.get(page);
	if (known) {
		return known;
	}
	const counted: Traffic = { inFlight: new Set(), last: Date.now() };
	traffic.set(page, counted);
	const end = (request: Request) => {
		if (counted.inFlight.delete(request)) {
			counted.last = Date.now();
		}
	};
	page.on("request", (request) => {
		if (request.isNavigationRequest() && request.frame() === page.mainFrame()) {
			counted.navigation = request;
		} else if (
			fromDocument(request, counted.left) &&
			withoutHash(page.url()) !== counted.left
		) {
			// The left document's request can be reported after the new document commits, and
			// then no event ends it.
			return;
		}
		counted.inFlight.add(request);
	});
	page.on("requestfinished", end);
	page.on("requestfailed", (request) => {
		if (request === counted.navigation) {
			counted.navigation = undefined;
		}
		end(request);
	});
	// A new document's commit ends the old one's requests, and no event says so.
	page.on("framenavigated", (frame) => {
		const { navigation } = counted;
		if (
			frame !== page.mainFrame() ||
			!navigation ||
			withoutHash(frame.url()) !== withoutHash(navigation.url())
		) {
			return;
		}
		counted.navigation = undefined;
		const { referer } = navigation.headers();
		counted.left =
			referer && withoutHash(referer) !== withoutHash(frame.url())
				? referer
				: undefined;
		for (const request of counted.inFlight) {
			if (request !== navigation) {
				end(request);
			}
		}
	});
	return counted;
};

/**
 * Whether `request` came from the document at `url`. Only a request to the document's own origin
 * carries the document's whole URL as its referer, so one off its origin, which carries the
 * origin alone, never matches.
 */
const fromDocument = (request: Request, url: string | undefined) =>
	url !== undefined &&
	request.headers().referer === url &&
	new URL(request.url()).origin === new URL(url).origin;

const withoutHash = (url: string) => url.split("#")[0];

const trackPages = (context: BrowserContext) => {
	for (const page of context.pages()) {
		track(page);
	}
	context.on("page", track);
};

/** Resolves once no request has been in flight for `quietMs`, counting from the call at the earliest. */
export const settle = async (page: Page, quietMs = 300) => {
	const counted = track(page);
	const called = Date.now();
	await expect
		.poll(
			() =>
				counted.inFlight.size === 0 &&
				Date.now() - Math.max(counted.last, called) >= quietMs,
			{ intervals: [50] },
		)
		.toBe(true);
};

/** Moves the pointer across `lines` as a reader heading for a row does, which brings the rows' Explore links without waiting for the page to go idle. */
export const approach = async (lines: Locator) => {
	await lines.scrollIntoViewIfNeeded();
	const box = await lines.boundingBox();
	if (!box) {
		throw new Error("The lines are not drawn");
	}
	const top = Math.max(box.y, 0);
	const mouse = lines.page().mouse;
	await mouse.move(box.x + 8, top + 8);
	await mouse.move(box.x + box.width / 2, top + 16, { steps: 4 });
};

/** How far the page is scrolled, once it has stopped. */
export const restingScroll = async (page: Page) => {
	let at = Number.NaN;
	await expect
		.poll(
			async () => {
				const last = at;
				at = await page.evaluate(() => window.scrollY);
				return at === last;
			},
			{ intervals: [150] },
		)
		.toBe(true);
	return at;
};

/** A query as the browser's store holds it. */
interface Persisted {
	queryKey: unknown[];
	state: { data: unknown };
}

/** The queries the signed in reader, the member unless named, has persisted. */
const persisted = (page: Page, uuid = seed.member.user.uuid) =>
	page.evaluate(
		(uuid) =>
			new Promise<Persisted[]>((resolve) => {
				const open = indexedDB.open("bencher-console");
				open.onerror = () => resolve([]);
				open.onsuccess = () => {
					const db = open.result;
					if (!db.objectStoreNames.contains("cache")) {
						db.close();
						return resolve([]);
					}
					const get = db.transaction("cache").objectStore("cache").get(uuid);
					get.onsuccess = () => {
						db.close();
						resolve(get.result?.state?.queries ?? []);
					};
					get.onerror = () => {
						db.close();
						resolve([]);
					};
				};
			}),
		uuid,
	);

/** How many queries the signed in reader, the member unless named, has persisted. */
export const persistedQueries = async (page: Page, uuid?: string) =>
	(await persisted(page, uuid)).length;

/** What the browser's store holds of the member's answer at `key`. */
export const persistedData = async <T>(page: Page, key: readonly unknown[]) =>
	(await persisted(page)).find(
		({ queryKey }) => JSON.stringify(queryKey) === JSON.stringify(key),
	)?.state.data as T | undefined;

/** The project's count of active alerts as the browser's store holds it. */
export const storedActive = async (page: Page, slug: string) =>
	(
		await persistedData<{ active_alerts: number }>(page, [
			"console",
			"project",
			slug,
		])
	)?.active_alerts;

/**
 * From now on the API takes each change of the project's alerts, but its answer
 * never comes. Resolves to a count of the changes it took.
 */
export const withholdAlertChanges = async (page: Page, slug: string) => {
	let taken = 0;
	await page.route(
		`${RELAY}/v0/console/projects/${slug}/alerts`,
		async (route) => {
			await route.fetch();
			taken += 1;
		},
	);
	return () => taken;
};
