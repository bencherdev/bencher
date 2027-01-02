import "../page.css";
import { render } from "solid-js/web";
import {
	type Mock,
	afterEach,
	beforeEach,
	describe,
	expect,
	test,
	vi,
} from "vitest";
import { page, userEvent } from "vitest/browser";
import {
	type JsonSetupCheckout,
	type JsonSetupOptions,
	OAuthScope,
	OAuthSetupState,
	SetupMatch,
	SetupPrivate,
	SetupProvider,
	SetupStepName,
	Visibility,
} from "../../../types/bencher";
import { scopeText } from "../../../components/auth/authorize/scope";
import { frames, moment } from "../../ui/testing";
import type { Reply, SetupEffects } from "./effects";
import { PROMISE_KEY } from "./promise";
import { AS_YOU } from "./rows";
import Setup from "./Setup";
import {
	ACME,
	CODE,
	CODE_END,
	FREE_ACME,
	GATEWAY,
	HELD,
	NEXT_CODE,
	NOW,
	PARSER,
	PRO_ACME,
	PROPOSAL,
	REQUEST,
	SESSION,
	SITE,
	STRIPE,
	WIDGETS,
	WITH_SITE,
	authorizationOf,
	effectsOf,
	hostedAcme,
	ok,
	optionsOf,
	privateOptions,
	projectOf,
	refused,
	repositoryOf,
	toCli,
	toCodePage,
} from "./testing";

let dispose: (() => void) | undefined;
beforeEach(async () => {
	await page.viewport(1280, 900);
});
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	localStorage.clear();
	vi.useRealTimers();
});

const open = (
	overrides: Partial<SetupEffects> = {},
	props: { code?: string; host?: string } = {},
) => {
	const effects = effectsOf(overrides);
	const root = document.createElement("main");
	document.body.append(root);
	dispose = render(
		() => <Setup uuid={REQUEST} effects={effects} {...props} />,
		root,
	);
	return effects;
};

const button = (name: string) =>
	page.getByRole("button", { name, exact: true });
/** A visibility by its name, or a plan by the start of its card. */
const radio = (name: string | RegExp) =>
	page.getByRole("radio", { name, exact: true });
const alert = () => page.getByRole("alert");
const status = () => page.getByRole("status");
const heading = () => page.getByRole("heading", { level: 1 });
const row = (label: string) =>
	[...document.querySelectorAll<HTMLElement>(".kv")].find(
		(row) => row.querySelector("dt")?.firstChild?.textContent === label,
	);
const said = (label: string) => row(label)?.querySelector("dd")?.textContent;
const project = () => page.getByRole("combobox", { name: "Project" });
/** What the project's row says against the choice. */
const no = () => document.querySelector('[data-state="no"]')?.textContent;
const view = (
	state: OAuthSetupState,
	more: Parameters<typeof authorizationOf>[0] = {},
) => ({ view: async () => ok(authorizationOf({ state, ...more })) });
const signedOut = { session: async () => undefined };
/** A read of the session that says nothing of who the person is. */
const lost = async (): Promise<never> => {
	throw new Error("The session answered 500");
};
const FORK = "https://github.com/ada/widgets";
const forked = (more: Parameters<typeof optionsOf>[0] = {}) =>
	optionsOf({
		repositories: [repositoryOf(), repositoryOf({ repository: FORK })],
		...more,
	});
const repository = () => page.getByRole("combobox", { name: "Repository" });
const SETUP_PAGE = `/console/setup?request=${REQUEST}`;
/** The page calls `go` with `to`, and not again a moment later, which a wait that is met does not see. */
const goesOnce = async (go: Mock<(to: string) => void>, to: string) => {
	await expect.poll(() => go.mock.calls).toEqual([[to]]);
	await moment();
	expect(go).toHaveBeenCalledOnce();
};
const approved = { code_expiration: CODE_END };
const listening = (promise: number) => ({
	listener: { until: "2026-12-28T12:20:00Z", promise },
});
/** Press a button as a keyboard does, which has nothing to press once the focus is gone. */
const enter = async (name: string) => {
	await expect.element(button(name)).toBeEnabled();
	(button(name).element() as HTMLElement).focus();
	await userEvent.keyboard("{Enter}");
};
/** Long enough for the browser to take the focus from a button that is off. */
const slowly = async <T,>(answer: T) => {
	await new Promise((resolve) => setTimeout(resolve, 100));
	return answer;
};
const checkout = (more: Partial<JsonSetupCheckout> = {}) => ({
	session: "cs_test_1",
	organization: ACME,
	paid: true,
	recorded: false,
	...more,
});

describe("load, signed out", () => {
	// Kills a page that asks for a choice before it knows who chooses, that
	// hides what is asked, or that tells of CI access nobody has judged yet.
	for (const state of [OAuthSetupState.Pending, OAuthSetupState.Checkout]) {
		test(`${state} shows the proposal, Sign in, Sign up, and Deny`, async () => {
			const effects = open({ ...signedOut, ...view(state) });
			await expect.element(heading()).toHaveTextContent("Set up Bencher");
			expect(said("device")).toBe("ada-mac");
			expect(said("repository")).toBe("github.com/acme/widgets");
			expect(said("project")).toBe("widgets");
			expect(said("can")).toBe("Act as you, without server admin");
			await expect
				.element(page.getByRole("heading", { name: "Sign in to approve" }))
				.toBeVisible();
			await expect
				.element(page.getByRole("link", { name: "Sign in", exact: true }))
				.toHaveAttribute("href", `/auth/login?authorization=${REQUEST}`);
			await expect
				.element(page.getByRole("link", { name: "Sign up" }))
				.toHaveAttribute("href", `/auth/signup?authorization=${REQUEST}`);
			await expect.element(button("Approve")).not.toBeInTheDocument();
			expect(effects.options).not.toHaveBeenCalled();
			await button("Deny").click();
			expect(effects.decide).toHaveBeenCalledExactlyOnceWith({
				approve: false,
			});
		});
	}

	// Kills a claim of the caller that passes for what the server knows: a
	// repository on any host for one on GitHub, or one that is public there.
	test("the repository has its host, and nothing that only the caller says", async () => {
		const claim = { id: 1, owner_id: 2, private: false };
		for (const host of ["evil.example", "github.com"]) {
			const repository = `https://${host}/acme/widgets`;
			const repositories = [{ repository, remotes: ["origin"], github: claim }];
			open({
				...signedOut,
				...view(OAuthSetupState.Pending, {
					proposal: { ...PROPOSAL, repositories },
				}),
			});
			await expect.poll(() => said("repository")).toBe(`${host}/acme/widgets`);
			dispose?.();
			document.body.replaceChildren();
		}
	});

	// Kills a project that the command names, told as a new one.
	test("the project that the command names is the one that it shows", async () => {
		open({
			...signedOut,
			...view(OAuthSetupState.Pending, {
				proposal: { ...PROPOSAL, project: "acme-site" },
			}),
		});
		await expect.poll(() => said("project")).toBe("acme-site");
	});

	// Kills an end that says nothing, and one that a person who paid, or who
	// has a code to take, cannot sign in at.
	for (const [state, words] of [
		[OAuthSetupState.Approved, "Request approved"],
		[OAuthSetupState.Denied, "Request denied"],
		[OAuthSetupState.Ended, "Request ended"],
	] as const) {
		test(`${state} says so, and offers Sign in`, async () => {
			open({ ...signedOut, ...view(state, { proposal: undefined }) });
			await expect.element(alert()).toHaveTextContent(words);
			await expect
				.element(page.getByRole("link", { name: "Sign in", exact: true }))
				.toHaveAttribute("href", `/auth/login?authorization=${REQUEST}`);
			await expect.element(button("Deny")).not.toBeInTheDocument();
		});
	}
});

describe("load, signed in", () => {
	test("denied is closed", async () => {
		open({
			...view(OAuthSetupState.Denied),
			options: async () => refused(404, "oauth_request_not_found"),
		});
		await expect.element(alert()).toHaveTextContent("Request denied");
		expect(page.getByText("bencher init").query()).toBeNull();
	});

	// Kills an end with no way on.
	test("ended has the command that starts again", async () => {
		const effects = open(
			{
				...view(OAuthSetupState.Ended),
				options: async () => refused(404, "oauth_request_not_found"),
			},
			{ host: "https://api.bencher.example" },
		);
		await expect.element(alert()).toHaveTextContent("Request ended");
		await button("Copy the command").click();
		expect(effects.copy).toHaveBeenCalledExactlyOnceWith(
			"bencher init --host https://api.bencher.example",
		);
		await expect
			.element(button("Copied the command"))
			.toHaveTextContent("Copied");
	});

	for (const [who, session] of [
		["signed in", {}],
		["signed out", signedOut],
	] as const) {
		test(`redeemed goes to the setup page, ${who}`, async () => {
			const effects = open({ ...view(OAuthSetupState.Redeemed), ...session });
			await goesOnce(effects.replace, SETUP_PAGE);
			expect(effects.leave).not.toHaveBeenCalled();
		});
	}

	// Kills an empty page while GitHub and Stripe are asked, and one that a
	// person who has just paid reads as a payment that is lost.
	test("the page says what it waits for", async () => {
		const answers: (() => void)[] = [];
		const wait = () =>
			new Promise<void>((resolve) => {
				answers.push(resolve);
			});
		let recorded = false;
		open({
			...view(OAuthSetupState.Checkout),
			options: async () => {
				await wait();
				return ok(privateOptions({ checkout: checkout({ recorded }) }));
			},
			record: async () => {
				await wait();
				recorded = true;
				return undefined;
			},
		});
		await expect.element(heading()).toHaveTextContent("Set up Bencher");
		await expect.element(status()).toHaveTextContent("Loading");
		await expect.poll(() => answers.length).toBe(1);
		answers[0]?.();
		await expect.element(status()).toHaveTextContent("Recording the payment");
		await expect.poll(() => answers.length).toBe(2);
		answers[1]?.();
		await expect.poll(() => answers.length).toBe(3);
		answers[2]?.();
		await expect
			.element(status())
			.toHaveTextContent("Returning you to this computer");
	});

	test("the tab has the setup's title", async () => {
		document.title = "Connect an app | Bencher";
		open();
		await expect.element(heading()).toBeVisible();
		expect(document.title).toBe("Set up Bencher | Bencher");
	});

	// Kills a page that selects something else than the server did.
	test("pending shows the choices that are selected", async () => {
		open();
		await expect.element(project()).toHaveValue(`new:${ACME}`);
		await expect
			.element(page.getByText("New in Acme", { exact: true }))
			.toBeVisible();
		await expect.element(radio("Public")).toBeChecked();
		await expect.element(radio(/^Free/)).toBeChecked();
		expect(said("signed in as")).toBe("ada@acme.dev");
		expect(said("can")).toContain(
			"Send runs from acme/widgets in GitHub Actions",
		);
		await expect.element(button("Approve")).toBeEnabled();
	});

	// Kills a checkout that nobody has started told as one to finish.
	test("pending has no checkout to finish", async () => {
		open({ options: async () => ok(privateOptions()) });
		await expect.element(radio(/^Pro/)).toBeChecked();
		expect(page.getByText("Checkout not finished").query()).toBeNull();
	});

	// Kills a checkout that the person came back from told as no checkout.
	test("checkout, not paid, shows the choices and that it is not finished", async () => {
		const effects = open({
			...view(OAuthSetupState.Checkout),
			options: async () =>
				ok(privateOptions({ checkout: checkout({ paid: false }) })),
		});
		await expect.element(page.getByText("Checkout not finished")).toBeVisible();
		await expect.element(radio("Private")).toBeChecked();
		await expect.element(button("Approve")).toBeEnabled();
		expect(effects.code).not.toHaveBeenCalled();
	});

	// Kills a checkout that is still to finish for a choice that needs none.
	test("a choice without Pro has no checkout to finish", async () => {
		open({
			...view(OAuthSetupState.Checkout),
			options: async () =>
				ok(privateOptions({ checkout: checkout({ paid: false }) })),
		});
		const unfinished = page.getByText("Checkout not finished");
		await expect.element(unfinished).toBeVisible();
		await radio("Public").click();
		await expect.element(radio(/^Free/)).toBeChecked();
		await expect.element(unfinished).not.toBeInTheDocument();
		await radio(/^Pro/).click();
		await expect.element(unfinished).toBeVisible();
	});

	// Kills a person who has paid told that they have not: before the payment
	// could be recorded, and after it was, when the code did not come.
	test("checkout, paid, is never told as not finished", async () => {
		const unfinished = () => page.getByText("Checkout not finished").query();
		open({
			...view(OAuthSetupState.Checkout),
			options: async () => ok(privateOptions({ checkout: checkout() })),
			record: async () => "Stripe is busy",
		});
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		await expect.element(radio(/^Pro/)).toBeChecked();
		expect(unfinished()).toBeNull();
		dispose?.();
		document.body.replaceChildren();

		for (const more of [
			{ checkout: checkout({ recorded: true }) },
			// An older payment of another organization, and a plan that somebody bought.
			{ checkout: checkout({ paid: false }) },
		]) {
			open({
				...view(OAuthSetupState.Checkout),
				options: async () =>
					ok(privateOptions({ organizations: [PRO_ACME], ...more })),
				code: async () => refused(503, "billing_unavailable"),
			});
			await expect.poll(() => row("plan")?.textContent).toContain("Current");
			expect(unfinished()).toBeNull();
			dispose?.();
			document.body.replaceChildren();
		}
	});

	// Kills a word about a new project's checkout beside a project that needs none.
	test("an existing project has no checkout to finish", async () => {
		open({
			...view(OAuthSetupState.Checkout),
			options: async () => ok(privateOptions({ projects: [projectOf()] })),
		});
		await expect.element(page.getByText("Checkout not finished")).toBeVisible();
		await project().selectOptions(`project:${WIDGETS}`);
		await expect
			.element(page.getByText("Checkout not finished"))
			.not.toBeInTheDocument();
		dispose?.();
		document.body.replaceChildren();

		open({
			...view(OAuthSetupState.Checkout),
			options: async () => ok(privateOptions({ selected: HELD })),
		});
		await expect.element(project()).toHaveDisplayValue("Choose a project");
		expect(page.getByText("Checkout not finished").query()).toBeNull();
	});

	// Kills a payment that needs another press.
	test("checkout, paid, records the plan, makes the code, and follows it", async () => {
		let recorded = false;
		const effects = open({
			...view(OAuthSetupState.Checkout),
			options: async () =>
				ok(privateOptions({ checkout: checkout({ recorded }) })),
			record: async () => {
				recorded = true;
				return undefined;
			},
		});
		await goesOnce(effects.leave, toCli());
		expect(effects.record).toHaveBeenCalledExactlyOnceWith(checkout());
		expect(effects.code).toHaveBeenCalledOnce();
		expect(effects.decide).not.toHaveBeenCalled();
	});

	test("checkout, paid, whose code is refused shows why and the choices", async () => {
		open({
			...view(OAuthSetupState.Checkout),
			options: async () =>
				ok(
					privateOptions({
						checkout: checkout({ recorded: true }),
						organizations: [{ ...FREE_ACME, trial: false }],
					}),
				),
			code: async () => refused(402, "plan_required"),
		});
		await expect.element(page.getByText("Plan ended")).toBeVisible();
		await expect.element(button("Approve")).toBeEnabled();
	});

	// Kills one person's setup shown to another.
	for (const state of [OAuthSetupState.Checkout, OAuthSetupState.Approved]) {
		test(`${state} by another person is closed`, async () => {
			const effects = open({
				...view(state, approved),
				options: async () => refused(404, "oauth_request_not_found"),
			});
			await expect.element(alert()).toHaveTextContent("Request answered");
			await expect.element(button("Approve")).not.toBeInTheDocument();
			await expect.element(button("Show code")).not.toBeInTheDocument();
			expect(effects.code).not.toHaveBeenCalled();
			await button("Use a different account").click();
			expect(effects.signOut).toHaveBeenCalledOnce();
		});
	}

	test("approved by this person is held, its code hidden", async () => {
		const effects = open(view(OAuthSetupState.Approved, approved));
		await expect.element(button("Show code")).toBeVisible();
		await expect.element(page.getByText("Hidden")).toBeVisible();
		await expect
			.element(page.getByRole("heading", { name: "Code for ada-mac" }))
			.toBeVisible();
		expect(effects.code).not.toHaveBeenCalled();
		expect(effects.leave).not.toHaveBeenCalled();
	});

	// Kills a page with no way on when Stripe or GitHub does not answer.
	test("options that do not load say why, and load again", async () => {
		const answers: Reply<ReturnType<typeof optionsOf>>[] = [
			refused(429, "rate_limited", "Wait 40 seconds"),
			ok(optionsOf()),
		];
		open({ options: async () => answers.shift() ?? ok(optionsOf()) });
		await expect.element(alert()).toHaveTextContent("Wait 40 seconds");
		await button("Try again").click();
		await expect.element(button("Approve")).toBeEnabled();
	});

	// Kills an old failure told of a request that is gone since, with a way to try
	// again that leads nowhere.
	test("options that do not load say nothing of a request that is gone since", async () => {
		const effects = open({
			options: async () =>
				refused(503, "billing_unavailable", "Billing is busy"),
		});
		await expect.element(alert()).toHaveTextContent("Billing is busy");
		effects.view.mockImplementation(async () =>
			refused(404, "oauth_request_not_found"),
		);
		await button("Try again").click();
		await expect.element(alert()).toHaveTextContent("Request ended");
		expect(button("Try again").query()).toBeNull();
	});

	// Kills a keyboard that is nowhere after Try again, whatever came of it.
	test("Try again keeps the focus, or gives it to what came", async () => {
		const answers = [
			refused(503, "billing_unavailable"),
			refused(503, "billing_unavailable"),
		];
		const effects = open({
			options: async () => slowly(answers.shift() ?? ok(optionsOf())),
		});
		await enter("Try again");
		await expect.poll(() => effects.options.mock.calls.length).toBe(2);
		await expect.element(button("Try again")).toBeEnabled();
		await expect.element(button("Try again")).toHaveFocus();
		await userEvent.keyboard("{Enter}");
		await expect.element(button("Approve")).toBeEnabled();
		await expect.element(heading()).toHaveFocus();
	});

	test("a session that ended meanwhile asks to sign in", async () => {
		open({ options: async () => refused(401, "invalid_credential") });
		await expect
			.element(page.getByRole("heading", { name: "Sign in to approve" }))
			.toBeVisible();
	});

	test("a request that is gone is closed", async () => {
		open({ view: async () => refused(404, "oauth_request_not_found") });
		await expect.element(alert()).toHaveTextContent("Request ended");
	});

	// Kills a page with nothing on it after Use a different account.
	test("a different account at a page that did not load can still try again", async () => {
		const answers = [refused(503, "unavailable", "Bencher is busy")];
		open({ view: async () => answers.shift() ?? ok(authorizationOf()) });
		await button("Use a different account").click();
		await expect
			.element(page.getByRole("link", { name: "Sign in", exact: true }))
			.toHaveAttribute("href", `/auth/login?authorization=${REQUEST}`);
		await expect.element(alert()).toHaveTextContent("Bencher is busy");
		await button("Try again").click();
		await expect.element(button("Approve")).toBeVisible();
	});
});

describe("a payment that is not recorded", () => {
	// Kills a payment that is found only in a setup's own state.
	for (const state of [
		OAuthSetupState.Pending,
		OAuthSetupState.Approved,
		OAuthSetupState.Denied,
		OAuthSetupState.Ended,
		OAuthSetupState.Redeemed,
	]) {
		test(`it is recorded first when the setup is ${state}`, async () => {
			const order: string[] = [];
			let recorded = false;
			const effects = open({
				...view(state, approved),
				options: async () => {
					order.push("options");
					return ok(optionsOf({ checkout: checkout({ recorded }) }));
				},
				record: async () => {
					order.push("record");
					recorded = true;
					return undefined;
				},
			});
			await expect.poll(() => order).toEqual(["options", "record", "options"]);
			if (state === OAuthSetupState.Redeemed) {
				await goesOnce(effects.replace, SETUP_PAGE);
			}
		});
	}

	// Kills a second payment that waits for another visit.
	test("each one that waits is recorded", async () => {
		const sessions = ["cs_test_1", "cs_test_2"];
		const effects = open({
			options: async () =>
				ok(
					optionsOf(
						sessions[0] === undefined
							? {}
							: { checkout: checkout({ session: sessions[0] }) },
					),
				),
			record: async () => {
				sessions.shift();
				return undefined;
			},
		});
		await expect.element(button("Approve")).toBeEnabled();
		expect(effects.record.mock.calls.map(([{ session }]) => session)).toEqual([
			"cs_test_1",
			"cs_test_2",
		]);
	});

	// Kills an end that hides what the person paid for.
	for (const [state, words] of [
		[OAuthSetupState.Ended, "Request ended"],
		[OAuthSetupState.Denied, "Request denied"],
	] as const) {
		test(`${state}, it names the organization, its plan, and the command`, async () => {
			open({
				...view(state),
				options: async () =>
					ok(
						optionsOf({
							organizations: [],
							checkout: checkout({ recorded: true }),
						}),
					),
				organization: async () => ok({ name: "Acme" }) as never,
			});
			await expect.element(alert()).toHaveTextContent(words);
			await expect.poll(() => said("organization")).toBe("Acme");
			expect(said("plan")).toBe("Pro");
			await expect.element(button("Copy the command")).toBeVisible();
		});

		// Kills a payment that nobody hears of because one name did not load.
		test(`${state}, it names the plan and the command without the organization`, async () => {
			open({
				...view(state),
				options: async () =>
					ok(optionsOf({ checkout: checkout({ recorded: true }) })),
				organization: async () => refused(500, "internal"),
			});
			await expect.element(alert()).toHaveTextContent(words);
			await expect.poll(() => said("plan")).toBe("Pro");
			expect(row("organization")).toBeUndefined();
			await expect.element(button("Copy the command")).toBeVisible();
		});
	}

	// Kills a plan that nobody has paid for, told as bought, also when the
	// organization got its plan from somebody else.
	for (const recorded of [false, true]) {
		test(`a checkout that is not paid names no plan at an end, ${recorded ? "with" : "without"} a plan`, async () => {
			const effects = open({
				...view(OAuthSetupState.Ended),
				options: async () =>
					ok(optionsOf({ checkout: checkout({ paid: false, recorded }) })),
			});
			await expect.element(alert()).toHaveTextContent("Request ended");
			expect(row("plan")).toBeUndefined();
			expect(effects.record).not.toHaveBeenCalled();
		});
	}

	// Kills an older request's payment that blocks this setup, or that fails
	// with no word of it.
	test("one that fails shows beside the choices, and can be tried again", async () => {
		const failures = ["Stripe is busy"];
		const effects = open({
			options: async () => ok(optionsOf({ checkout: checkout() })),
			record: async () => failures.shift(),
		});
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		await expect.element(button("Approve")).toBeEnabled();
		await button("Try again").click();
		await expect
			.poll(() => effects.record.mock.calls.length)
			.toBeGreaterThan(1);
	});

	/** Choices beside a payment whose first record fails, and later ones as `isFixed` says. */
	const waiting = (
		of: typeof optionsOf,
		isFixed: () => boolean,
		more: Partial<SetupEffects> = {},
		organizations = [PRO_ACME],
	) => {
		let recorded = false;
		return open({
			projects: async () => ok(WITH_SITE),
			options: async () =>
				ok(
					of({
						checkout: checkout({ recorded }),
						...(recorded ? { organizations } : {}),
					}),
				),
			record: async () => {
				await slowly(undefined);
				recorded = isFixed();
				return recorded ? undefined : "Stripe is busy";
			},
			...more,
		});
	};

	// Kills a try for an older payment that puts the server's choice back for the
	// person's, such as a public project for a private one.
	for (const [outcome, fixed] of [
		["fails again", false],
		["succeeds", true],
	] as const) {
		for (const [what, of, choose, sent] of [
			[
				"Private",
				optionsOf,
				() => radio("Private").click(),
				// The organization of the payment has its plan now.
				{ visibility: Visibility.Private, pro: !fixed },
			],
			[
				"Free",
				privateOptions,
				() => radio(/^Free/).click(),
				{ visibility: Visibility.Public, pro: false },
			],
			[
				"another project",
				optionsOf,
				async () => {
					await expect
						.element(page.getByRole("option", { name: "site" }))
						.toBeInTheDocument();
					await project().selectOptions(`project:${SITE}`);
				},
				{ project: SITE },
			],
		] as const) {
			test(`${what} stays chosen when the next try ${outcome}`, async () => {
				let isFixed = false;
				const effects = waiting(of, () => isFixed);
				await expect.element(alert()).toHaveTextContent("Stripe is busy");
				await choose();
				isFixed = fixed;
				await button("Try again").click();
				await expect.poll(() => effects.record.mock.calls.length).toBe(2);
				await expect.element(button("Approve")).toBeEnabled();
				if (fixed) {
					await expect.element(alert()).not.toBeInTheDocument();
				} else {
					await expect.element(alert()).toHaveTextContent("Stripe is busy");
				}
				await button("Approve").click();
				expect(effects.decide.mock.calls[0]?.[0]).toMatchObject({
					setup: { ...HELD, ...sent },
				});
			});
		}
	}

	// Kills a choice that is lost because the options did not load again.
	for (const [what, more] of [
		["options", { options: async () => refused(503, "x", "Billing is busy") }],
		["request", { view: async () => refused(503, "x", "Billing is busy") }],
		["session", { session: lost }],
		[
			"session after a checkout",
			{ ...view(OAuthSetupState.Checkout), session: lost },
		],
	] as const) {
		test(`a choice stays when the ${what} did not load again`, async () => {
			const effects = waiting(optionsOf, () => false);
			await expect.element(alert()).toHaveTextContent("Stripe is busy");
			await radio("Private").click();
			Object.entries(more).forEach(([name, answer]) => {
				effects[name as "options"].mockImplementation(answer as never);
			});
			await button("Try again").click();
			await expect
				.element(alert())
				.toHaveTextContent(
					what.startsWith("session")
						? "Bencher could not be reached. Try again."
						: "Billing is busy",
				);
			await expect.element(button("Try again")).toBeEnabled();
			await expect.element(radio("Private")).toBeChecked();
			expect(said("signed in as")).toBe("ada@acme.dev");
		});
	}

	// Kills a payment for this setup that needs another press once it is recorded,
	// and a code for a choice that the person has changed since.
	test("this setup's own payment goes on once it is recorded", async () => {
		let isFixed = false;
		const effects = waiting(
			privateOptions,
			() => isFixed,
			view(OAuthSetupState.Checkout),
		);
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		isFixed = true;
		await button("Try again").click();
		await expect.poll(() => effects.leave.mock.calls).toEqual([[toCli()]]);
		expect(effects.code).toHaveBeenCalledOnce();
	});

	test("this setup's own payment waits for a choice that changed since", async () => {
		let isFixed = false;
		const effects = waiting(
			privateOptions,
			() => isFixed,
			view(OAuthSetupState.Checkout),
		);
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		await radio("Public").click();
		isFixed = true;
		await button("Try again").click();
		await expect.element(alert()).not.toBeInTheDocument();
		await expect.element(button("Approve")).toBeEnabled();
		await expect.element(radio("Public")).toBeChecked();
		expect(effects.code).not.toHaveBeenCalled();
	});

	// Kills a refusal that goes away while its row still waits, and one that
	// stays though the payment has answered it.
	test("a try keeps a refusal of the project, and no other that it answers", async () => {
		for (const [refusal, words, isKept] of [
			[refused(404, "project_not_found"), "Deleted", true],
			[refused(402, "plan_required"), "Plan ended", false],
		] as const) {
			let isFixed = false;
			waiting(privateOptions, () => isFixed, { decide: async () => refusal });
			await expect.element(alert()).toHaveTextContent("Stripe is busy");
			await button("Approve").click();
			await expect.element(page.getByText(words)).toBeVisible();
			isFixed = true;
			await button("Try again").click();
			await expect
				.element(page.getByText("Stripe is busy"))
				.not.toBeInTheDocument();
			await expect.element(button("Deny")).toBeEnabled();
			expect(page.getByText(words).query() !== null).toBe(isKept);
			dispose?.();
			document.body.replaceChildren();
		}
	});

	// Kills a keyboard that is nowhere once the button that it pressed is gone.
	test("the focus is at the next Try again, or at the choices", async () => {
		let isFixed = false;
		const effects = waiting(optionsOf, () => isFixed);
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		await enter("Try again");
		await expect.poll(() => effects.record.mock.calls.length).toBe(2);
		await expect.element(button("Try again")).toHaveFocus();
		isFixed = true;
		await userEvent.keyboard("{Enter}");
		await expect.element(alert()).not.toBeInTheDocument();
		await expect.element(heading()).toHaveFocus();
	});

	// Kills a focus that is taken from where the person has moved it.
	test("the focus stays where the person moved it meanwhile", async () => {
		const link = document.createElement("a");
		link.href = "/docs/";
		link.textContent = "Docs";
		document.body.append(link);
		const effects = waiting(optionsOf, () => false);
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		let answer: (() => void) | undefined;
		effects.record.mockImplementation(async () => {
			await new Promise<void>((resolve) => {
				answer = resolve;
			});
			return "Stripe is busy";
		});
		await enter("Try again");
		await expect.element(button("Deny")).toBeDisabled();
		link.focus();
		await expect.poll(() => effects.record.mock.calls.length).toBe(2);
		answer?.();
		await expect.element(button("Try again")).toBeEnabled();
		await expect
			.element(page.getByRole("link", { name: "Docs" }))
			.toHaveFocus();
	});

	test("the focus is at an end that has nothing more to try", async () => {
		let isFixed = false;
		waiting(optionsOf, () => isFixed, view(OAuthSetupState.Denied));
		await expect.element(page.getByText("Stripe is busy")).toBeVisible();
		isFixed = true;
		await enter("Try again");
		await expect.poll(() => said("plan")).toBe("Pro");
		await expect.element(heading()).toHaveFocus();
	});

	// Kills a code in hand that the next try takes away.
	test("one that fails beside a code leaves the code", async () => {
		let isFixed = false;
		waiting(optionsOf, () => isFixed, {
			...view(OAuthSetupState.Approved, approved),
			code: async () => ok({ url: toCli(), hold: true }),
		});
		await button("Show code").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		isFixed = true;
		await enter("Try again");
		await expect.element(alert()).not.toBeInTheDocument();
		await expect
			.element(page.getByRole("heading", { name: "Code for ada-mac" }))
			.toHaveFocus();
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	// Kills a payment that nobody hears of any more, because the options that
	// name it did not load again.
	for (const state of [OAuthSetupState.Approved, OAuthSetupState.Denied]) {
		test(`one at a setup that is ${state} can be tried until it is read`, async () => {
			const effects = waiting(optionsOf, () => false, view(state, approved));
			await expect.element(page.getByText("Stripe is busy")).toBeVisible();
			effects.options.mockImplementation(async () =>
				refused(503, "billing_unavailable", "Billing is busy"),
			);
			await button("Try again").click();
			await expect.element(page.getByText("Billing is busy")).toBeVisible();
			await expect.element(button("Try again")).toBeEnabled();
		});
	}

	// Kills a person who comes back from Stripe to a request that is over and
	// hears nothing of a payment that could not be read.
	for (const [state, words] of [
		[OAuthSetupState.Ended, "Request ended"],
		[OAuthSetupState.Denied, "Request denied"],
		[OAuthSetupState.Approved, undefined],
		[OAuthSetupState.Redeemed, "Request approved"],
	] as const) {
		for (const [what, answer, failure] of [
			[
				"a refusal",
				refused(503, "billing_unavailable", "Billing is busy"),
				"Billing is busy",
			],
			[
				"no answer",
				{ ok: false } as Reply<never>,
				"Bencher could not be reached",
			],
			[
				"a limit",
				refused(429, "rate_limited", "Wait 40 seconds"),
				"Wait 40 seconds",
			],
		] as const) {
			test(`one that is not read at the first load can be tried again, ${state}, ${what}`, async () => {
				let isBack = false;
				const effects = open({
					...view(state, approved),
					options: async () =>
						isBack ? ok(optionsOf({ checkout: checkout() })) : answer,
					record: async () => "Stripe is busy",
				});
				await expect.element(page.getByText(failure)).toBeVisible();
				if (words) {
					await expect.element(page.getByText(words)).toBeVisible();
				} else {
					await expect.element(button("Show code")).toBeVisible();
				}
				expect(effects.replace).not.toHaveBeenCalled();
				isBack = true;
				await button("Try again").click();
				await expect.element(page.getByText("Stripe is busy")).toBeVisible();
				expect(effects.record).toHaveBeenCalledOnce();
			});
		}
	}

	// Kills a try that reads the options of the code's page and leaves it with no
	// word of the repository.
	test("a try names the repository that the code is for", async () => {
		let isBack = false;
		open({
			...view(OAuthSetupState.Approved, approved),
			options: async () =>
				isBack
					? ok(optionsOf({}))
					: refused(503, "billing_unavailable", "Billing is busy"),
		});
		await expect.element(page.getByText("Billing is busy")).toBeVisible();
		expect(page.getByText("acme/widgets").query()).toBeNull();
		isBack = true;
		await button("Try again").click();
		await expect.element(page.getByText("acme/widgets")).toBeVisible();
	});

	// Kills a person who comes back from Stripe signed in, and who is asked to sign
	// in, because one read of the session failed.
	for (const [state, next] of [
		[OAuthSetupState.Pending, "Approve"],
		[OAuthSetupState.Checkout, "Approve"],
		[OAuthSetupState.Approved, "Show code"],
		[OAuthSetupState.Denied, undefined],
		[OAuthSetupState.Ended, undefined],
		[OAuthSetupState.Redeemed, undefined],
	] as const) {
		test(`a session that did not load at first can be tried again, ${state}`, async () => {
			const effects = open({ ...view(state, approved), session: lost });
			await expect
				.element(alert())
				.toHaveTextContent("Bencher could not be reached. Try again.");
			expect(document.body.textContent).not.toMatch(/to approve|Request/);
			expect(effects.replace).not.toHaveBeenCalled();
			effects.session.mockImplementation(async () => SESSION);
			effects.options.mockImplementation(async () =>
				ok(optionsOf({ checkout: checkout() })),
			);
			effects.record.mockImplementation(async () => "Stripe is busy");
			await button("Try again").click();
			await expect.element(page.getByText("Stripe is busy")).toBeVisible();
			if (next) {
				await expect.element(button(next)).toBeEnabled();
			}
		});
	}

	// Kills choices for a request that is over, since nobody could say who reads them.
	for (const state of [OAuthSetupState.Approved, OAuthSetupState.Ended]) {
		test(`the choices go when the request is ${state} and the session did not load`, async () => {
			const effects = waiting(optionsOf, () => false);
			await expect.element(alert()).toHaveTextContent("Stripe is busy");
			effects.view.mockImplementation(async () =>
				ok(authorizationOf({ state, ...approved })),
			);
			effects.session.mockImplementation(lost);
			await button("Try again").click();
			await expect.element(button("Approve")).not.toBeInTheDocument();
			await expect
				.element(alert())
				.toHaveTextContent("Bencher could not be reached. Try again.");
			await expect.element(button("Try again")).toBeEnabled();
		});
	}

	// Kills an error with a way to try again beside a page that has nothing to try.
	test("a try that finds the request answered says so, and has no other", async () => {
		const effects = waiting(optionsOf, () => false);
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		effects.options.mockImplementation(async () =>
			refused(404, "oauth_request_not_found"),
		);
		effects.view.mockImplementation(async () =>
			ok(authorizationOf({ state: OAuthSetupState.Approved, ...approved })),
		);
		await button("Try again").click();
		await expect.element(alert()).toHaveTextContent("Request answered");
		expect(button("Try again").query()).toBeNull();
	});

	// Kills one person's payment told to the next one.
	test("a session that ended since does not hear of it", async () => {
		const effects = waiting(
			optionsOf,
			() => false,
			view(OAuthSetupState.Denied),
		);
		await expect.element(page.getByText("Stripe is busy")).toBeVisible();
		effects.options.mockImplementation(async () =>
			refused(401, "invalid_credential", "The session ended"),
		);
		await button("Try again").click();
		await expect
			.element(page.getByRole("link", { name: "Sign in", exact: true }))
			.toBeVisible();
		await expect.element(alert()).toHaveTextContent("Request denied");
		expect(button("Try again").query()).toBeNull();
	});

	// Kills a code made for a checkout of this setup that nobody has paid,
	// because an older one was.
	test("an older payment that fails makes no code for this setup", async () => {
		const effects = open({
			...view(OAuthSetupState.Checkout),
			options: async () => ok(privateOptions({ checkout: checkout() })),
			record: async () => "Stripe is busy",
		});
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		expect(effects.code).not.toHaveBeenCalled();
	});

	test("one that fails at a closed setup shows beside its end", async () => {
		open({
			...view(OAuthSetupState.Redeemed),
			options: async () => ok(optionsOf({ checkout: checkout() })),
			record: async () => "Stripe is busy",
		});
		await expect.element(page.getByText("Stripe is busy")).toBeVisible();
		await expect
			.element(page.getByRole("link", { name: "Continue" }))
			.toHaveAttribute("href", SETUP_PAGE);
	});
});

describe("choices", () => {
	test("Approve waits for a project", async () => {
		const effects = open({
			options: async () =>
				ok(
					optionsOf({
						projects: [
							projectOf({
								repository: undefined,
								matched: SetupMatch.Workflow,
							}),
						],
						new_name: "widgets-2",
						selected: HELD,
					}),
				),
		});
		await expect.element(button("Approve")).toBeDisabled();
		await expect
			.element(page.getByText("widgets in Acme, or a new one"))
			.toBeVisible();
		await expect
			.element(page.getByText("Choose", { exact: true }))
			.toBeVisible();
		await project().selectOptions(`project:${WIDGETS}`);
		await button("Approve").click();
		expect(effects.decide).toHaveBeenCalledExactlyOnceWith({
			approve: true,
			setup: { ...HELD, project: WIDGETS },
		});
	});

	test("Approve waits for a project that the person can manage", async () => {
		open({
			options: async () =>
				ok(optionsOf({ no_access: ["acme-widgets"], selected: HELD })),
		});
		await expect.poll(no).toBe("No access");
		await expect.element(project()).toHaveDisplayValue("acme-widgets");
		await expect.element(button("Approve")).toBeDisabled();
		await project().selectOptions(`new:${ACME}`);
		await expect.element(button("Approve")).toBeEnabled();
	});

	test("Approve waits for a visibility", async () => {
		const effects = open({
			options: async () =>
				ok(
					optionsOf({
						plans: false,
						organizations: [hostedAcme(SetupPrivate.Unavailable)],
						selected: { ...HELD, organization: ACME, name: "widgets" },
					}),
				),
		});
		await expect.element(button("Approve")).toBeDisabled();
		await expect.element(radio("Private")).toBeDisabled();
		expect(row("plan")).toBeUndefined();
		await radio("Public").click();
		await button("Approve").click();
		expect(effects.decide).toHaveBeenCalledExactlyOnceWith({
			approve: true,
			setup: {
				...HELD,
				organization: ACME,
				name: "widgets",
				visibility: Visibility.Public,
				pro: false,
			},
		});
	});

	// Kills an approval that sends another project than the monorepo's chosen one.
	test("a monorepo's projects are in the one select", async () => {
		const effects = open({
			options: async () =>
				ok(
					optionsOf({
						organizations: [PRO_ACME],
						projects: [
							projectOf({
								uuid: GATEWAY,
								name: "gateway",
								visibility: Visibility.Private,
							}),
							projectOf({ uuid: PARSER, name: "parser" }),
						],
						selected: HELD,
					}),
				),
		});
		await expect.element(page.getByText("2 projects in Acme")).toBeVisible();
		await project().selectOptions(`project:${GATEWAY}`);
		await expect
			.element(page.getByText("In Acme", { exact: true }))
			.toBeVisible();
		expect(said("visibility")).toBe("Private");
		expect(row("plan")?.textContent).toContain("Current");
		await button("Approve").click();
		expect(effects.decide).toHaveBeenCalledExactlyOnceWith({
			approve: true,
			setup: { ...HELD, project: GATEWAY },
		});
	});

	// Kills a person's own project that the setup cannot be for, because the
	// checkout does not name it.
	test("the person's other projects are there, with their facts", async () => {
		const effects = open({
			projects: async () => ok(WITH_SITE),
		});
		await expect
			.element(page.getByRole("option", { name: "site" }))
			.toBeInTheDocument();
		await expect.element(project()).toHaveValue(`new:${ACME}`);
		await project().selectOptions(`project:${SITE}`);
		await expect.poll(() => said("visibility")).toBe("Public");
		expect(effects.facts).toHaveBeenCalledExactlyOnceWith(SITE);
		expect(said("can")).toContain("Send runs from acme/widgets");
		await button("Approve").click();
		expect(effects.decide.mock.calls[0]?.[0]).toMatchObject({
			setup: { project: SITE },
		});
	});

	// Kills a promise of CI access to a project that another repository holds, and
	// one that is made before anybody has read who does.
	test("a project of another repository gets no line about CI", async () => {
		let answer: (() => void) | undefined;
		open({
			projects: async () => ok(WITH_SITE),
			facts: async () => {
				await new Promise<void>((resolve) => {
					answer = resolve;
				});
				return ok({
					visibility: Visibility.Private,
					holder: "https://github.com/acme/site",
					repository: "https://github.com/acme/site",
				});
			},
		});
		await expect
			.element(page.getByRole("option", { name: "site" }))
			.toBeInTheDocument();
		await project().selectOptions(`project:${SITE}`);
		await expect.poll(() => answer).toBeDefined();
		expect(said("can")).toBe("Act as you, without server admin");
		await expect.element(button("Approve")).toBeDisabled();
		answer?.();
		await expect
			.element(page.getByText("In Acme · acme/site", { exact: true }))
			.toBeVisible();
		expect(said("visibility")).toBe("Private");
		expect(said("can")).toBe("Act as you, without server admin");
		await expect.element(button("Approve")).toBeEnabled();
	});

	// Kills a setup that moves from one repository to another with no word of it.
	test("a project that is set up for another repository says so", async () => {
		open({
			projects: async () => ok(WITH_SITE),
			facts: async () =>
				ok({
					visibility: Visibility.Public,
					holder: undefined,
					repository: "https://gitlab.com/acme/site",
				}),
		});
		await expect
			.element(page.getByRole("option", { name: "site" }))
			.toBeInTheDocument();
		await project().selectOptions(`project:${SITE}`);
		await expect
			.element(
				page.getByText("In Acme · gitlab.com/acme/site", { exact: true }),
			)
			.toBeVisible();
		// Nobody holds it, so the approval moves it here.
		expect(said("can")).toContain("Send runs from acme/widgets");
		await expect.element(button("Approve")).toBeEnabled();
	});

	// Kills an approval of what the page could not read, and a row that is blank.
	test("facts that did not load say so, and load again", async () => {
		const answers: Reply<never>[] = [refused(503, "unavailable")];
		open({
			projects: async () => ok(WITH_SITE),
			facts: async () =>
				answers.shift() ??
				ok({
					visibility: Visibility.Public,
					holder: undefined,
					repository: undefined,
				}),
		});
		await expect
			.element(page.getByRole("option", { name: "site" }))
			.toBeInTheDocument();
		await project().selectOptions(`project:${SITE}`);
		await expect.element(alert()).toHaveTextContent("Not loaded");
		await expect.element(button("Approve")).toBeDisabled();
		await button("Try again").click();
		await expect.element(button("Approve")).toBeEnabled();
		await expect.element(project()).toHaveFocus();
		expect(said("visibility")).toBe("Public");
	});

	for (const [status, code, words] of [
		[403, "permission_denied", "No access"],
		[404, "project_not_found", "Deleted"],
	] as const) {
		test(`a project whose facts answer ${status} says ${words}`, async () => {
			open({
				projects: async () => ok(WITH_SITE),
				facts: async () => refused(status, code),
			});
			await expect
				.element(page.getByRole("option", { name: "site" }))
				.toBeInTheDocument();
			await project().selectOptions(`project:${SITE}`);
			await expect.poll(no).toBe(words);
			await expect.element(button("Approve")).toBeDisabled();
			await expect.element(button("Try again")).not.toBeInTheDocument();
		});
	}

	// Kills an approval of a repository, or of a project, that no row shows.
	for (const [count, repositories] of [
		[1, [repositoryOf()]],
		[2, forked().repositories],
	] as const) {
		test(`a repository that is not among the ${count} listed waits for a choice`, async () => {
			const effects = open({
				options: async () =>
					ok(
						optionsOf({
							repositories: [...repositories],
							selected: {
								...optionsOf().selected,
								repository: "https://github.com/acme/upstream",
							},
						}),
					),
			});
			await expect
				.element(repository())
				.toHaveDisplayValue("Choose a repository");
			await expect
				.element(page.getByText("Choose", { exact: true }))
				.toBeVisible();
			await expect.element(button("Approve")).toBeDisabled();
			(repository().element() as HTMLElement).focus();
			await repository().selectOptions(HELD.repository);
			await expect.element(repository()).toHaveFocus();
			await button("Approve").click();
			expect(effects.decide.mock.calls[0]?.[0]).toMatchObject({
				setup: HELD,
			});
		});
	}

	test("a project that no list has waits for a choice", async () => {
		open({
			options: async () =>
				ok(optionsOf({ selected: { ...HELD, project: SITE } })),
		});
		await expect.element(project()).toHaveDisplayValue("Choose a project");
		await expect.poll(() => said("visibility")).toBe("Public");
		await expect.element(button("Approve")).toBeDisabled();
	});

	test("Free selects Public, and Public with Pro stays", async () => {
		open({ options: async () => ok(privateOptions()) });
		await expect.element(radio("Private")).toBeChecked();
		await radio(/^Free/).click();
		await expect.element(radio("Public")).toBeChecked();
		await radio(/^Pro/).click();
		await expect.element(radio("Public")).toBeChecked();
		await expect.element(radio(/^Pro/)).toBeChecked();
	});

	// Kills controls that are drawn again at each press, which a keyboard then
	// falls out of.
	test("the arrow keys keep their place in a choice", async () => {
		open({ options: async () => ok(optionsOf()) });
		for (const [from, to] of [
			["Public", "Private"],
			[/^Pro/, /^Free/],
		] as const) {
			await expect.element(radio(from)).toBeChecked();
			(radio(from).element() as HTMLElement).focus();
			await userEvent.keyboard("{ArrowRight}");
			await expect.element(radio(to)).toBeChecked();
			await expect.element(radio(to)).toHaveFocus();
		}
		(project().element() as HTMLElement).focus();
		await project().selectOptions(`new:${ACME}`);
		await expect.element(project()).toHaveFocus();
	});

	// Kills an organization whose payment failed that is offered a second plan,
	// or that gets no way to repair the first.
	test("a plan that is not active leads to Billing", async () => {
		open({
			options: async () =>
				ok(
					optionsOf({
						organizations: [{ ...PRO_ACME, private: SetupPrivate.Inactive }],
					}),
				),
		});
		await expect
			.element(page.getByRole("link", { name: "Billing" }))
			.toHaveAttribute("href", "/console/organizations/acme/billing");
		await expect.element(radio("Private")).toBeDisabled();
	});
});

describe("Approve", () => {
	test("an old sign-in signs in again, and the same press goes on once", async () => {
		const answers = [refused(403, "fresh_sign_in"), ok({ url: toCli() })];
		const effects = open({
			decide: async () => answers.shift() ?? refused(500, "x"),
		});
		await button("Approve").click();
		await expect.poll(() => effects.leave.mock.calls).toEqual([[toCli()]]);
		expect(effects.signInAgain).toHaveBeenCalledOnce();
		expect(effects.decide).toHaveBeenCalledTimes(2);
		expect(effects.decide.mock.calls[1]).toEqual(effects.decide.mock.calls[0]);
	});

	test("a sign-in not done again leaves the choices as they were", async () => {
		const effects = open({
			decide: async () => refused(403, "fresh_sign_in"),
			signInAgain: async () => false,
		});
		await radio("Private").click();
		await button("Approve").click();
		await expect
			.element(alert())
			.toHaveTextContent("Sign in again to approve.");
		await expect.element(radio("Private")).toBeChecked();
		expect(effects.decide).toHaveBeenCalledOnce();
		await expect.element(button("Approve")).toBeEnabled();
	});

	test("a checkout leaves for Stripe", async () => {
		const effects = open({
			options: async () => ok(privateOptions()),
			decide: async () => ok({ url: STRIPE }),
		});
		await button("Approve").click();
		await expect.element(status()).toHaveTextContent("Opening the checkout");
		expect(effects.leave).toHaveBeenCalledExactlyOnceWith(STRIPE);
	});

	test("a checkout that no longer fits ends the request", async () => {
		let state = OAuthSetupState.Pending;
		open({
			view: async () => ok(authorizationOf({ state })),
			options: async () => ok(privateOptions()),
			decide: async () => {
				state = OAuthSetupState.Ended;
				return refused(404, "oauth_request_not_found");
			},
		});
		await button("Approve").click();
		await expect.element(alert()).toHaveTextContent("Request ended");
		await expect.element(heading()).toHaveFocus();
		await expect.element(button("Copy the command")).toBeVisible();
	});

	// Kills an open request of another person told as one that ended.
	test("a request that another person approved since says so", async () => {
		let state = OAuthSetupState.Pending;
		open({
			view: async () => ok(authorizationOf({ state })),
			decide: async () => {
				state = OAuthSetupState.Checkout;
				return refused(404, "oauth_request_not_found");
			},
		});
		await button("Approve").click();
		await expect.element(alert()).toHaveTextContent("Request answered");
		await expect.element(heading()).toHaveFocus();
		await expect.element(button("Copy the command")).not.toBeInTheDocument();
		await expect.element(button("Use a different account")).toBeVisible();
	});

	test("a request that is gone since is ended", async () => {
		let isGone = false;
		open({
			view: async () =>
				isGone
					? refused(404, "oauth_request_not_found")
					: ok(authorizationOf()),
			decide: async () => {
				isGone = true;
				return refused(404, "oauth_request_not_found");
			},
		});
		await button("Approve").click();
		await expect.element(alert()).toHaveTextContent("Request ended");
		await expect.element(button("Copy the command")).toBeVisible();
	});

	// Kills a guess at a request that the page could not read.
	test("a request that did not load since leaves the choices", async () => {
		let isDown = false;
		open({
			view: async () => (isDown ? { ok: false } : ok(authorizationOf())),
			decide: async () => {
				isDown = true;
				return refused(404, "oauth_request_not_found");
			},
		});
		await radio("Private").click();
		await button("Approve").click();
		await expect
			.element(alert())
			.toHaveTextContent("Bencher could not be reached. Try again.");
		await expect.element(radio("Private")).toBeChecked();
	});

	// Kills a payment that the press found, and that the newest choice loses.
	test("a payment that waits is recorded, and the same press goes once more", async () => {
		let recorded = true;
		const answers = [refused(409, "setup_refused"), ok({ url: toCli() })];
		const effects = open({
			options: async () =>
				ok(optionsOf(recorded ? {} : { checkout: checkout() })),
			decide: async () => {
				recorded = false;
				return answers.shift() ?? refused(500, "x");
			},
			record: async () => {
				recorded = true;
				return undefined;
			},
		});
		await button("Approve").click();
		await expect.poll(() => effects.leave.mock.calls).toEqual([[toCli()]]);
		expect(effects.record).toHaveBeenCalledOnce();
		expect(effects.decide.mock.calls[1]).toEqual(effects.decide.mock.calls[0]);
	});

	// Kills a refusal that an older payment's failure hides, and a press that goes
	// again though nothing was recorded.
	test("a payment that is not recorded leaves the refusal of the press", async () => {
		let made = false;
		const effects = open({
			options: async () =>
				ok(
					optionsOf({
						checkout: checkout(),
						projects: made
							? [projectOf({ visibility: Visibility.Private })]
							: [],
					}),
				),
			decide: async () => {
				made = true;
				return refused(
					409,
					"setup_refused",
					"Another approval of this setup already made the private project (widgets).",
				);
			},
			record: async () => "Stripe is busy",
		});
		await expect.element(alert()).toHaveTextContent("Stripe is busy");
		await button("Approve").click();
		await expect.poll(no).toBe("Exists as Private in Acme");
		await expect.element(page.getByText("Stripe is busy")).toBeVisible();
		await expect.element(project()).toHaveFocus();
		expect(effects.decide).toHaveBeenCalledOnce();
	});

	// Kills a code that names the repository of the choice before it.
	test("the code is for the repository that was approved", async () => {
		let paid = false;
		let recorded = false;
		let state = OAuthSetupState.Pending;
		const effects = open({
			view: async () => ok(authorizationOf({ state, ...approved })),
			options: async () =>
				ok(forked(paid ? { checkout: checkout({ recorded }) } : {})),
			decide: async () => {
				if (!paid) {
					paid = true;
					return refused(409, "setup_refused");
				}
				state = OAuthSetupState.Approved;
				return ok({ url: toCli(), hold: true });
			},
			record: async () => {
				recorded = true;
				return undefined;
			},
		});
		await repository().selectOptions(FORK);
		await button("Approve").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
		expect(document.querySelector(".eyebrow")?.textContent).toBe("ada/widgets");
		expect(effects.decide.mock.calls.at(-1)?.[0]).toMatchObject({
			setup: { repository: FORK },
		});
	});

	// Kills a choice that changes on the page after it was sent.
	test("nothing can be chosen while the answer is on its way", async () => {
		let answer: (() => void) | undefined;
		open({
			options: async () => ok(privateOptions()),
			decide: async () => {
				await new Promise<void>((resolve) => {
					answer = resolve;
				});
				return ok({ url: STRIPE });
			},
		});
		await button("Approve").click();
		for (const name of ["Public", "Private", /^Free/, /^Pro/]) {
			await expect.element(radio(name)).toBeDisabled();
		}
		await expect.element(project()).toBeDisabled();
		// Kills a closed option that looks like one that nobody can choose.
		expect(document.querySelector("[data-off]")).toBeNull();
		answer?.();
		await expect.element(status()).toHaveTextContent("Opening the checkout");
	});

	// Kills a code that the page does not know told as a checkout.
	for (const [what, answer] of [
		["a code of another form", { url: `${toCodePage("c0de")}` }],
		["no code, and a hold", { url: STRIPE, hold: true }],
		["no code, and a promise", { url: STRIPE, promise: 1 }],
	] as const) {
		test(`an answer with ${what} is a failure`, async () => {
			const effects = open({ decide: async () => ok(answer) });
			await button("Approve").click();
			await expect
				.element(alert())
				.toHaveTextContent("Bencher could not be reached. Try again.");
			expect(effects.leave).not.toHaveBeenCalled();
			await expect.element(button("Approve")).toBeEnabled();
		});
	}

	// Kills a press that is sent again though nothing has changed since.
	test("a payment that is recorded sends no second press", async () => {
		const effects = open({
			options: async () =>
				ok(optionsOf({ checkout: checkout({ recorded: true }) })),
			decide: async () => refused(409, "setup_refused"),
		});
		await button("Approve").click();
		await expect.element(alert()).toHaveTextContent("The API's message");
		expect(effects.decide).toHaveBeenCalledOnce();
		expect(effects.record).not.toHaveBeenCalled();
	});

	test("a promise that is not used is remembered, and the browser leaves", async () => {
		const effects = open({
			decide: async () => ok({ url: toCli(), promise: 4 }),
		});
		await button("Approve").click();
		await expect
			.element(status())
			.toHaveTextContent("Returning you to this computer");
		expect(effects.leave).toHaveBeenCalledExactlyOnceWith(toCli());
		expect(localStorage.getItem(PROMISE_KEY)).toBe(`{"${REQUEST}":4}`);
	});

	// Kills a code page that cannot name its device, or make a new code.
	test("the code page gets the request with its code", async () => {
		const effects = open({
			decide: async () => ok({ url: toCodePage() }),
		});
		await button("Approve").click();
		expect(effects.leave).toHaveBeenCalledExactlyOnceWith(
			`${toCodePage()}&request=${REQUEST}`,
		);
	});

	// Kills a browser sent to a port where nobody listens, or sent to it twice.
	for (const [when, answer] of [
		["nobody listens", { url: toCli(), hold: true }],
		["the promise is used", { url: toCli(), promise: 4 }],
	] as const) {
		test(`the page is held with the code when ${when}`, async () => {
			localStorage.setItem(PROMISE_KEY, JSON.stringify({ [REQUEST]: 4 }));
			let state = OAuthSetupState.Pending;
			const effects = open({
				view: async () => ok(authorizationOf({ state, ...approved })),
				decide: async () => {
					state = OAuthSetupState.Approved;
					return ok(answer);
				},
			});
			await button("Approve").click();
			await expect
				.element(page.getByText(`bencher init --code ${CODE}`))
				.toBeVisible();
			await expect.element(page.getByText(/^Expires in 4:4\d$/)).toBeVisible();
			// The code took the place of what was pressed.
			await expect
				.element(page.getByRole("heading", { name: "Code for ada-mac" }))
				.toHaveFocus();
			await button("Copy the command").click();
			expect(effects.copy).toHaveBeenCalledExactlyOnceWith(
				`bencher init --code ${CODE}`,
			);
			expect(effects.leave).not.toHaveBeenCalled();
		});
	}

	// Kills an address that is no web page, which a browser must never open.
	test("an answer that is no address is a failure", async () => {
		const effects = open({
			decide: async () => ok({ url: "javascript:alert(1)" }),
		});
		await button("Approve").click();
		await expect
			.element(alert())
			.toHaveTextContent("Bencher could not be reached. Try again.");
		expect(effects.leave).not.toHaveBeenCalled();
	});

	test("a session that ended asks to sign in", async () => {
		open({ decide: async () => refused(401, "invalid_credential") });
		await button("Approve").click();
		await expect
			.element(page.getByRole("heading", { name: "Sign in to approve" }))
			.toHaveFocus();
	});
});

describe("a choice that the server refuses", () => {
	test("a plan that ended says so on its row", async () => {
		let ended = false;
		open({
			options: async () =>
				ok(
					privateOptions(
						ended
							? { organizations: [{ ...FREE_ACME, trial: false }] }
							: { organizations: [PRO_ACME] },
					),
				),
			decide: async () => {
				ended = true;
				return refused(402, "plan_required");
			},
		});
		await button("Approve").click();
		await expect.element(page.getByText("Plan ended")).toBeVisible();
		await expect.element(radio(/^Pro/)).toBeChecked();
		expect(row("plan")?.textContent).not.toContain("free trial");
		await expect.element(button("Approve")).toBeEnabled();
	});

	test("a project made with the other visibility says so, until a new choice", async () => {
		let made = false;
		open({
			options: async () =>
				ok(
					optionsOf({
						projects: made
							? [projectOf({ visibility: Visibility.Private })]
							: [],
					}),
				),
			decide: async () => {
				made = true;
				return refused(
					409,
					"setup_refused",
					"Another approval already made the private project (widgets).",
				);
			},
		});
		await button("Approve").click();
		await expect.poll(no).toBe("Exists as Private in Acme");
		await expect.element(button("Approve")).toBeDisabled();
		// Kills a new project of the person's that turns into one they cannot have.
		await expect.element(project()).toHaveValue(`new:${ACME}`);
		await expect.element(radio("Public")).toBeChecked();
		await project().selectOptions(`project:${WIDGETS}`);
		await expect.poll(no).toBeUndefined();
		await expect.element(button("Approve")).toBeEnabled();
	});

	// Kills the advice about a payment lost behind a guess at another cause.
	test("a refusal for a payment says so beside a project of the same name", async () => {
		open({
			options: async () =>
				ok(
					optionsOf({
						projects: [projectOf()],
						selected: privateOptions().selected,
					}),
				),
			decide: async () =>
				refused(409, "setup_refused", "Another Leader has already paid"),
		});
		await button("Approve").click();
		await expect
			.element(alert())
			.toHaveTextContent("Another Leader has already paid");
		expect(no()).toBeUndefined();
		await expect.element(button("Approve")).toBeEnabled();
	});

	// Kills a refusal that a screen reader does not say, and one that leaves a
	// keyboard nowhere.
	test("a refusal is an alert, and the focus is at its row", async () => {
		const answers = [
			refused(402, "plan_required"),
			refused(404, "project_not_found"),
			refused(503, "billing_unavailable"),
		];
		open({
			options: async () => ok(privateOptions()),
			decide: async () => {
				// Long enough for the browser to take the focus from a button that is off.
				await new Promise((resolve) => setTimeout(resolve, 100));
				return answers.shift() ?? refused(500, "x");
			},
		});
		const enter = async () => {
			await expect.element(button("Approve")).toBeEnabled();
			(button("Approve").element() as HTMLElement).focus();
			await userEvent.keyboard("{Enter}");
		};
		await enter();
		await expect.element(alert()).toHaveTextContent("Plan ended");
		await expect.element(radio(/^Pro/)).toHaveFocus();
		await expect
			.element(page.getByRole("radiogroup", { name: "Plan" }))
			.toBeVisible();
		await enter();
		await expect.element(alert()).toHaveTextContent("Deleted");
		await expect.element(project()).toHaveFocus();
		await expect.element(project()).toHaveAccessibleDescription(/Deleted$/);
		await project().selectOptions(`new:${ACME}`);
		await enter();
		await expect.element(alert()).toHaveTextContent("The API's message");
		await expect.element(button("Approve")).toHaveFocus();
	});

	for (const [status, code, words] of [
		[404, "project_not_found", "Deleted"],
		[403, "permission_denied", "No access"],
	] as const) {
		test(`${code} says ${words} on the project's row`, async () => {
			let gone = false;
			open({
				options: async () =>
					ok(
						gone
							? optionsOf({ selected: HELD })
							: optionsOf({
									projects: [projectOf()],
									selected: { ...HELD, project: WIDGETS },
								}),
					),
				decide: async () => {
					gone = true;
					return refused(status, code);
				},
			});
			await button("Approve").click();
			await expect.poll(no).toBe(words);
			await expect.element(project()).toHaveDisplayValue("widgets");
			await expect.element(button("Approve")).toBeDisabled();
		});
	}

	// Kills an approval of a repository that is no longer listed after a refusal.
	test("a repository that is gone since waits for a choice", async () => {
		let gone = false;
		open({
			options: async () => ok(gone ? optionsOf() : forked()),
			decide: async () => {
				gone = true;
				return refused(503, "billing_unavailable");
			},
		});
		await repository().selectOptions(FORK);
		await button("Approve").click();
		await expect.element(alert()).toHaveTextContent("The API's message");
		await expect.element(button("Approve")).toBeDisabled();
		await expect.element(heading()).toHaveFocus();
	});

	// Kills a refusal with no row that says nothing.
	for (const [status, code] of [
		[409, "setup_refused"],
		[429, "rate_limited"],
		[503, "billing_unavailable"],
		[409, "oauth_request_answered"],
	] as const) {
		test(`${code} says what the API said`, async () => {
			open({ decide: async () => refused(status, code) });
			await button("Approve").click();
			await expect.element(alert()).toHaveTextContent("The API's message");
			await expect.element(button("Approve")).toBeEnabled();
		});
	}

	test("a request that was answered elsewhere shows how", async () => {
		let state = OAuthSetupState.Pending;
		open({
			view: async () => ok(authorizationOf({ state })),
			decide: async () => {
				state = OAuthSetupState.Denied;
				return refused(409, "oauth_request_answered");
			},
		});
		await button("Approve").click();
		await expect.element(alert()).toHaveTextContent("Request denied");
	});
});

describe("held", () => {
	/** How often the page asks how its request stands. */
	const POLL = 2_000;
	beforeEach(() => {
		vi.useFakeTimers({
			toFake: [
				"setTimeout",
				"clearTimeout",
				"setInterval",
				"clearInterval",
				"Date",
			],
		});
	});
	/** Move the clock, which takes no real time, and give the page `count` frames to act: 6 take 100 ms. */
	const move = async (ms: number, count = 2) => {
		await vi.advanceTimersByTimeAsync(ms);
		await frames(count);
	};
	/** Move the clock on to the page's next question, whose answer the page then has. */
	const next = () => move(POLL);
	/** A setup that is approved, whose CLI makes the promise `promise` once it is set. */
	const held = (more: Partial<SetupEffects> = {}) => {
		const cli: { state: OAuthSetupState; promise?: number } = {
			state: OAuthSetupState.Approved,
		};
		const effects = open({
			view: async () =>
				ok(
					authorizationOf({
						state: cli.state,
						...approved,
						...(cli.promise === undefined ? {} : listening(cli.promise)),
					}),
				),
			...more,
		});
		return { cli, effects };
	};

	// Kills a page that waits on after the agent came back, one that sends a
	// code it has shown, and one that catches the browser twice.
	test("a promise that is not used gets a new code, once", async () => {
		const { cli, effects } = held({
			code: async () => ok({ url: toCli(NEXT_CODE), promise: 1 }),
		});
		await expect.element(button("Show code")).toBeVisible();
		cli.promise = 1;
		await next();
		expect(effects.leave.mock.calls).toEqual([[toCli(NEXT_CODE)]]);
		expect(effects.code).toHaveBeenCalledOnce();
		expect(localStorage.getItem(PROMISE_KEY)).toBe(`{"${REQUEST}":1}`);
	});

	test("a promise that is used does not leave", async () => {
		localStorage.setItem(PROMISE_KEY, JSON.stringify({ [REQUEST]: 1 }));
		const { cli, effects } = held();
		cli.promise = 1;
		// The page asked twice as it opened, and not again before its time.
		await move(POLL - 1);
		expect(effects.view).toHaveBeenCalledTimes(2);
		await move(1);
		expect(effects.view).toHaveBeenCalledTimes(3);
		expect(effects.code).not.toHaveBeenCalled();
		expect(effects.leave).not.toHaveBeenCalled();
	});

	// Kills a browser sent to a CLI that stopped while its code was made, and a
	// promise that this uses up.
	test("a CLI that stopped meanwhile leaves the code here", async () => {
		const answers = [ok({ url: toCli(), hold: true })];
		const { cli, effects } = held({
			code: async () =>
				answers.shift() ?? ok({ url: toCli(NEXT_CODE), promise: 1 }),
		});
		cli.promise = 1;
		await expect.element(page.getByText(CODE)).toBeVisible();
		expect(effects.leave).not.toHaveBeenCalled();
		await next();
		expect(effects.leave.mock.calls).toEqual([[toCli(NEXT_CODE)]]);
	});

	// Kills a page that waits on for a request that is gone, or still asks for it.
	test("a request that is gone meanwhile is ended", async () => {
		let isGone = false;
		const { effects } = held({
			view: async () =>
				isGone
					? refused(404, "oauth_request_not_found")
					: ok(
							authorizationOf({ state: OAuthSetupState.Approved, ...approved }),
						),
		});
		await expect.element(button("Show code")).toBeVisible();
		isGone = true;
		await next();
		await expect.element(alert()).toHaveTextContent("Request ended");
		const asked = effects.view.mock.calls.length;
		await next();
		await next();
		expect(effects.view).toHaveBeenCalledTimes(asked);
	});

	// Kills an approval of another account told as one that ended.
	test("a new code for an account that did not approve says so", async () => {
		held({ code: async () => refused(404, "oauth_request_not_found") });
		await button("Show code").click();
		await expect.element(alert()).toHaveTextContent("Request answered");
		await expect.element(heading()).toHaveFocus();
		await expect.element(button("Copy the command")).not.toBeInTheDocument();
	});

	// Kills a promise that one bad answer uses up while the agent still listens.
	test("a code that did not come is asked for again", async () => {
		const answers = [
			refused(503, "billing_unavailable"),
			ok({ url: toCli(), promise: 1 }),
		];
		const { cli, effects } = held({
			code: async () => answers.shift() ?? refused(500, "x"),
		});
		cli.promise = 1;
		await expect.element(alert()).toBeVisible();
		await next();
		expect(effects.leave.mock.calls).toEqual([[toCli()]]);
	});

	// Kills a code that a limit, or Stripe, holds back for a moment told as a
	// choice that was refused.
	for (const status of [429, 503]) {
		test(`a new code that answers ${status} stays with its code page`, async () => {
			const { effects } = held({ code: async () => refused(status, "later") });
			await button("Show code").click();
			await expect.element(alert()).toHaveTextContent("The API's message");
			await expect.element(button("Show code")).toHaveFocus();
			expect(effects.options).toHaveBeenCalledOnce();
		});
	}

	// Kills a promise that is used up by a code that never came: the agent still
	// listens, and the person would have to paste.
	test("a promise survives a code that was refused", async () => {
		const { cli, effects } = held({
			code: async () => refused(402, "plan_required"),
			decide: async () => ok({ url: toCli(), promise: 1 }),
		});
		cli.promise = 1;
		await expect.element(page.getByText("Plan ended")).toBeVisible();
		await button("Approve").click();
		await expect.poll(() => effects.leave.mock.calls).toEqual([[toCli()]]);
	});

	// Kills 2 requests for a code at once, whose first code is dead when the
	// browser leaves with it.
	for (const first of ["the page", "the person"]) {
		test(`one code is on its way at a time, when ${first} asked`, async () => {
			const answers: (() => void)[] = [];
			const { cli, effects } = held({
				code: async () => {
					await new Promise<void>((resolve) => {
						answers.push(resolve);
					});
					return ok({ url: toCli(), promise: 1 });
				},
			});
			await expect.element(button("Show code")).toBeVisible();
			if (first === "the person") {
				await button("Show code").click();
			}
			cli.promise = 1;
			const asked = effects.view.mock.calls.length;
			await next();
			expect(effects.view).toHaveBeenCalledTimes(asked + 1);
			expect(answers).toHaveLength(1);
			await expect.element(button("Show code")).toBeDisabled();
			expect(effects.code).toHaveBeenCalledOnce();
			expect(effects.leave).not.toHaveBeenCalled();
		});
	}

	// Kills a page that is gone and still sends the browser away, or still asks.
	test("a code that comes after the page is gone goes nowhere", async () => {
		let answer: (() => void) | undefined;
		const { cli, effects } = held({
			code: async () => {
				await new Promise<void>((resolve) => {
					answer = resolve;
				});
				return ok({ url: toCli(), promise: 1 });
			},
		});
		cli.promise = 1;
		await expect.poll(() => answer).toBeDefined();
		dispose?.();
		answer?.();
		const asked = effects.view.mock.calls.length;
		await move(POLL, 6);
		expect(effects.leave).not.toHaveBeenCalled();
		expect(effects.view).toHaveBeenCalledTimes(asked);
	});

	// Kills a new code that the page cannot read and says nothing of.
	test("a new code of another form says that it did not come", async () => {
		held({ code: async () => ok({ url: toCli("c0de"), hold: true }) });
		await button("Show code").click();
		await expect
			.element(alert())
			.toHaveTextContent("Bencher could not be reached. Try again.");
		await expect.element(button("Show code")).toBeEnabled();
	});

	// Kills a dead code with the end of another one.
	test("a code that another tab replaced is hidden", async () => {
		let end = CODE_END;
		held({
			view: async () =>
				ok(
					authorizationOf({
						state: OAuthSetupState.Approved,
						code_expiration: end,
					}),
				),
			code: async () => ok({ url: toCli(), hold: true }),
		});
		await button("Show code").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
		end = "2026-12-28T12:09:48Z";
		await next();
		await expect.element(page.getByText("Hidden")).toBeVisible();
		expect(page.getByText(CODE).query()).toBeNull();
		await expect.element(page.getByText(/^Expires/)).not.toBeInTheDocument();
		await button("Show code").click();
		await expect.element(page.getByText(/^Expires in 9:4\d$/)).toBeVisible();
	});

	// Kills an answer that left before the new code was made, and that then hides it.
	test("an old answer does not hide a new code", async () => {
		const LAST = "2026-12-28T12:01:00Z";
		let late: (() => void) | undefined;
		let reads = 0;
		held({
			view: async () => {
				reads++;
				if (reads === 3) {
					await new Promise<void>((resolve) => {
						late = resolve;
					});
				}
				const isOld = reads < 3 || late !== undefined;
				return ok(
					authorizationOf({
						state: OAuthSetupState.Approved,
						code_expiration: isOld && reads <= 3 ? LAST : CODE_END,
					}),
				);
			},
			code: async () => ok({ url: toCli(), hold: true }),
		});
		await expect.element(button("Show code")).toBeVisible();
		await next();
		expect(late).toBeDefined();
		await button("Show code").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
		reads = 3;
		late?.();
		await move(100, 6);
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	// Kills a new code that is hidden because the page could not read its end.
	test("a new code stays when its end comes later", async () => {
		let reads = 0;
		let made = 0;
		held({
			view: async () => {
				reads++;
				if (made === 1) {
					made++;
					return { ok: false };
				}
				return ok(
					authorizationOf({
						state: OAuthSetupState.Approved,
						code_expiration: made ? CODE_END : "2026-12-28T12:01:00Z",
					}),
				);
			},
			code: async () => {
				made++;
				return ok({ url: toCli(), hold: true });
			},
		});
		await button("Show code").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
		await next();
		await expect.element(page.getByText(/^Expires in 4:4\d$/)).toBeVisible();
		const asked = reads;
		await next();
		expect(reads).toBe(asked + 1);
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	// Kills a countdown that an answer which took long moves back up.
	test("the countdown goes by the answer that is furthest ahead", async () => {
		const ahead = NOW - Date.now();
		let late = 0;
		const { effects } = held({
			view: async () => ({
				ok: true,
				data: authorizationOf({
					state: OAuthSetupState.Approved,
					...approved,
				}),
				at: Date.now() + ahead - late,
			}),
			code: async () => ok({ url: toCli(), hold: true }),
		});
		await button("Show code").click();
		await expect.element(page.getByText(/^Expires in 4:4\d$/)).toBeVisible();
		late = 30_000;
		const asked = effects.view.mock.calls.length;
		await next();
		await next();
		expect(effects.view).toHaveBeenCalledTimes(asked + 2);
		// 1 look, since a countdown that moved back up gets here again in time.
		expect(page.getByText(/^Expires in 4:4\d$/).query()).not.toBeNull();
	});

	// Kills a page that nobody asks for any more once its request looked closed.
	test("a request that waits again is asked for again", async () => {
		let reads = 0;
		const { effects } = held({
			view: async () => {
				reads++;
				return ok(
					authorizationOf({
						state:
							reads === 2 ? OAuthSetupState.Pending : OAuthSetupState.Approved,
						...approved,
					}),
				);
			},
			code: async () => ok({ url: toCli(), hold: true }),
		});
		// The page loads, asks, loads again, and asks again.
		await expect.poll(() => effects.view.mock.calls.length).toBe(4);
		await next();
		expect(effects.view).toHaveBeenCalledTimes(5);
		await button("Show code").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	test("Show code and New code show the command with the new code", async () => {
		const codes = [CODE, NEXT_CODE];
		const { effects } = held({
			code: async () => ok({ url: toCli(codes.shift()), hold: true }),
		});
		await button("Show code").click();
		await expect
			.element(page.getByText(`bencher init --code ${CODE}`))
			.toBeVisible();
		// The button that was pressed is gone.
		await expect
			.element(page.getByRole("heading", { name: "Code for ada-mac" }))
			.toHaveFocus();
		await button("Copy the command").click();
		await expect.element(button("Copied the command")).toBeVisible();
		await button("New code").click();
		await expect
			.element(page.getByText(`bencher init --code ${NEXT_CODE}`))
			.toBeVisible();
		// Kills a new command that says it was copied.
		await expect.element(button("Copy the command")).toBeVisible();
		await expect.element(button("New code")).toHaveFocus();
		expect(effects.leave).not.toHaveBeenCalled();
	});

	// Kills a new code that shows as expired, by the end of the last one.
	test("a new code shows once its own end is known", async () => {
		let answer: (() => void) | undefined;
		let made = false;
		held({
			view: async () => {
				if (made) {
					await new Promise<void>((resolve) => {
						answer = resolve;
					});
				}
				return ok(
					authorizationOf({ state: OAuthSetupState.Approved, ...approved }),
				);
			},
			code: async () => {
				made = true;
				return ok({ url: toCli(), hold: true });
			},
		});
		await button("Show code").click();
		await expect.poll(() => answer).toBeDefined();
		expect(page.getByText(CODE).query()).toBeNull();
		made = false;
		answer?.();
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	// Kills a command that sends a self-hosted server's code to Bencher Cloud.
	test("the command names a server that is not Bencher Cloud", async () => {
		open(view(OAuthSetupState.Approved, approved), {
			host: "https://api.bencher.example",
		});
		await button("Show code").click();
		await expect
			.element(
				page.getByText(
					`bencher init --host https://api.bencher.example --code ${CODE}`,
				),
			)
			.toBeVisible();
	});

	test("a code that expired gives way to a new one", async () => {
		const opened = Date.now();
		const { effects } = held({
			view: async () => ({
				ok: true,
				data: authorizationOf({
					state: OAuthSetupState.Approved,
					code_expiration: "2026-12-28T12:00:02Z",
				}),
				at: NOW + Date.now() - opened,
			}),
			code: async () => ok({ url: toCli(), hold: true }),
		});
		await button("Show code").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
		await next();
		await expect.element(page.getByText("Expired")).toBeVisible();
		expect(page.getByText(CODE).query()).toBeNull();
		await expect.element(button("Copy the command")).not.toBeInTheDocument();
		await expect
			.element(button("New code"))
			.toHaveAttribute("data-variant", "primary");
		expect(effects.code).toHaveBeenCalledOnce();
	});

	test("a new code that is refused goes back to the choices, with why", async () => {
		held({
			options: async () => ok(privateOptions()),
			code: async () => refused(402, "plan_required"),
		});
		await button("Show code").click();
		await expect.element(page.getByText("Plan ended")).toBeVisible();
		await expect.element(button("Approve")).toBeEnabled();
		await expect.element(radio(/^Pro/)).toHaveFocus();
	});

	test("a new code that did not come says why, and stays", async () => {
		held({ code: async () => refused(503, "billing_unavailable") });
		await button("Show code").click();
		await expect.element(alert()).toHaveTextContent("The API's message");
		await expect.element(button("Show code")).toBeEnabled();
	});

	test("redeemed goes to the setup page", async () => {
		const { cli, effects } = held();
		await expect.element(button("Show code")).toBeVisible();
		cli.state = OAuthSetupState.Redeemed;
		await next();
		expect(effects.replace.mock.calls).toEqual([[SETUP_PAGE]]);
		const asked = effects.view.mock.calls.length;
		await next();
		await next();
		expect(effects.view).toHaveBeenCalledTimes(asked);
	});

	// Kills a page that asks on after the end.
	test("an end closes the page", async () => {
		const { cli, effects } = held();
		await expect.element(button("Show code")).toBeVisible();
		cli.state = OAuthSetupState.Ended;
		await next();
		await expect.element(alert()).toHaveTextContent("Request ended");
		const asked = effects.view.mock.calls.length;
		await next();
		await next();
		expect(effects.view).toHaveBeenCalledTimes(asked);
	});

	// Kills a Back to a page that the browser kept, which says for good that it
	// is on its way.
	test("a page that the browser brings back loads again", async () => {
		const effects = open({
			decide: async () => ok({ url: toCli(), promise: 1 }),
		});
		await button("Approve").click();
		await expect.element(status()).toBeVisible();
		const asked = effects.view.mock.calls.length;
		dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
		await expect
			.poll(() => effects.view.mock.calls.length)
			.toBeGreaterThan(asked);
		await expect.element(button("Approve")).toBeVisible();
		// Kills a page that is gone and still asks.
		const last = effects.view.mock.calls.length;
		dispose?.();
		dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));
		expect(effects.view.mock.calls.length).toBe(last);
	});
});

describe("the code page", () => {
	const codePage = (more: Partial<SetupEffects> = {}) =>
		open(
			{
				view: async () =>
					ok(
						authorizationOf(
							{ state: OAuthSetupState.Approved, ...approved },
							"build-box",
						),
					),
				...more,
			},
			{ code: CODE },
		);

	// Kills a page that shows a code with nothing to run it with, or for no
	// device or repository.
	test("it has the steps and the whole command", async () => {
		const next = {
			provider: SetupProvider.GitHub,
			steps: [
				SetupStepName.RepositoryLinked,
				SetupStepName.Baseline,
				SetupStepName.PullRequest,
				SetupStepName.Checked,
			],
		};
		const effects = codePage({ options: async () => ok(optionsOf({ next })) });
		await expect.element(heading()).toHaveTextContent("Set up Bencher");
		await expect
			.element(page.getByRole("heading", { name: "Code for build-box" }))
			.toBeVisible();
		await expect.element(page.getByText("acme/widgets")).toBeVisible();
		await expect
			.element(page.getByText(`bencher init --code ${CODE}`))
			.toBeVisible();
		expect(
			[...document.querySelectorAll("ol > li")].map(
				(step) => step.querySelector(".su-name")?.textContent,
			),
		).toEqual([
			"Approved",
			"Repository linked",
			"Baseline",
			"Pull request",
			"Checked",
		]);
		await expect.element(page.getByText("Waiting for the code")).toBeVisible();
		await expect.element(page.getByText(/^Expires in 4:4\d$/)).toBeVisible();
		expect(effects.code).not.toHaveBeenCalled();
	});

	const steps = () =>
		[...document.querySelectorAll("ol > li")].map(
			(step) => step.querySelector(".su-name")?.textContent,
		);

	// Kills steps that change under the reader once the code is used.
	test("its steps are those of the approved repository", async () => {
		const options = optionsOf({
			next: {
				provider: SetupProvider.GitLab,
				steps: [
					SetupStepName.Key,
					SetupStepName.Baseline,
					SetupStepName.PullRequest,
					SetupStepName.Checked,
				],
			},
		});
		const expected = [
			"Approved",
			"Key",
			"Baseline",
			"Merge request",
			"Checked",
		];
		codePage({ options: async () => ok(options) });
		await expect.poll(steps).toEqual(expected);
		dispose?.();
		document.body.replaceChildren();

		// The same right after the press, since the server says them once it has the choice
		let state = OAuthSetupState.Pending;
		open({
			view: async () => ok(authorizationOf({ state })),
			options: async () =>
				ok(state === OAuthSetupState.Pending ? optionsOf() : options),
			decide: async () => {
				state = OAuthSetupState.Approved;
				return ok({ url: toCli(), hold: true });
			},
		});
		await button("Approve").click();
		await expect.poll(steps).toEqual(expected);
		dispose?.();
		document.body.replaceChildren();

		// Nobody says what was approved, so only the steps of every setup are there
		codePage(signedOut);
		await expect
			.poll(steps)
			.toEqual(["Approved", "Baseline", "Pull request", "Checked"]);
	});

	// Kills a code that waits for a slow read of the options, and steps of an earlier
	// choice beside it meanwhile.
	test("the code shows at once, and its steps follow", async () => {
		const withKey = (provider: SetupProvider) =>
			ok(
				optionsOf({
					next: {
						provider,
						steps: [SetupStepName.Key, SetupStepName.PullRequest],
					},
				}),
			);
		let arrive: (options: Reply<JsonSetupOptions>) => void = () => {};
		const late = new Promise<Reply<JsonSetupOptions>>((resolve) => {
			arrive = resolve;
		});
		let state = OAuthSetupState.Pending;
		open({
			view: async () => ok(authorizationOf({ state })),
			options: async () =>
				state === OAuthSetupState.Pending
					? withKey(SetupProvider.GitHub)
					: late,
			decide: async () => {
				state = OAuthSetupState.Approved;
				return ok({ url: toCli(), hold: true });
			},
		});
		await button("Approve").click();
		await expect.element(page.getByText(CODE)).toBeVisible();
		expect(steps()).toEqual([
			"Approved",
			"Baseline",
			"Pull request",
			"Checked",
		]);
		arrive(withKey(SetupProvider.GitLab));
		await expect.poll(steps).toEqual(["Approved", "Key", "Merge request"]);
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	// Kills a code in hand that a session that ended, or a failed read, hides.
	test("the code shows with no session, and with no answer", async () => {
		codePage(signedOut);
		await expect.element(page.getByText(CODE)).toBeVisible();
		dispose?.();
		document.body.replaceChildren();

		codePage({ view: async () => ({ ok: false }) });
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	// Kills a payment that nobody hears of, since the page could not say who paid.
	test("the code shows with why a session did not load", async () => {
		codePage({ session: lost });
		await expect.element(page.getByText(CODE)).toBeVisible();
		await expect
			.element(alert())
			.toHaveTextContent("Bencher could not be reached. Try again.");
		await button("Try again").click();
		await expect.element(alert()).not.toBeInTheDocument();
		await expect.element(page.getByText(CODE)).toBeVisible();
	});

	// Kills the code of the address after the page has moved past it: the server
	// takes only a newer one.
	test("the code in the address is for the first load alone", async () => {
		let reads = 0;
		codePage({
			view: async () => {
				reads++;
				return ok(
					authorizationOf({
						state:
							reads === 2 ? OAuthSetupState.Pending : OAuthSetupState.Approved,
						...approved,
					}),
				);
			},
		});
		await expect.element(page.getByText("Hidden")).toBeVisible();
		expect(page.getByText(CODE).query()).toBeNull();
	});

	// Kills a code of a request that is gone, which no CLI can use.
	test("a request that is gone has no code", async () => {
		const effects = codePage({
			view: async () => refused(404, "oauth_request_not_found"),
		});
		await expect.element(alert()).toHaveTextContent("Request ended");
		expect(page.getByText(CODE).query()).toBeNull();
		expect(effects.view).toHaveBeenCalledOnce();
	});

	// Kills the code of an address that an end has made useless.
	for (const [state, words] of [
		[OAuthSetupState.Denied, "Request denied"],
		[OAuthSetupState.Ended, "Request ended"],
	] as const) {
		test(`${state} shows no code`, async () => {
			const effects = codePage(view(state));
			await expect.element(alert()).toHaveTextContent(words);
			expect(page.getByText(CODE).query()).toBeNull();
			// Nor for a moment, until the page asks again.
			expect(effects.view).toHaveBeenCalledOnce();
		});
	}

	test("what is no code is never shown", async () => {
		open(view(OAuthSetupState.Approved, approved), { code: "<b>run me</b>" });
		await expect.element(button("Show code")).toBeVisible();
		expect(document.body.textContent).not.toContain("run me");
	});
});

describe("Deny", () => {
	test("a promise that is not used sends the browser to the CLI", async () => {
		const denied = "http://127.0.0.1:53682/callback?error=access_denied";
		const effects = open({
			decide: async () => ok({ url: denied, promise: 2 }),
		});
		await button("Deny").click();
		await expect.poll(() => effects.leave.mock.calls).toEqual([[denied]]);
		expect(localStorage.getItem(PROMISE_KEY)).toBe(`{"${REQUEST}":2}`);
	});

	// Kills a browser sent to nobody with a denial.
	for (const [when, answer] of [
		["nobody listens", { url: toCli(), hold: true }],
		["the promise is used", { url: toCli(), promise: 2 }],
		["the answer goes to the code page", { url: toCodePage() }],
	] as const) {
		test(`it is closed when ${when}`, async () => {
			localStorage.setItem(PROMISE_KEY, JSON.stringify({ [REQUEST]: 2 }));
			const effects = open({ decide: async () => ok(answer) });
			await button("Deny").click();
			await expect.element(alert()).toHaveTextContent("Request denied");
			await expect.element(heading()).toHaveFocus();
			expect(effects.leave).not.toHaveBeenCalled();
		});
	}

	// Kills an address that is no web page, which a browser must never open.
	test("it is closed when the answer is no address", async () => {
		const effects = open({
			decide: async () => ok({ url: "javascript:alert(1)", promise: 1 }),
		});
		await button("Deny").click();
		await expect.element(alert()).toHaveTextContent("Request denied");
		expect(effects.leave).not.toHaveBeenCalled();
	});

	// Kills a request that was answered elsewhere told as one that failed.
	for (const status of [404, 409]) {
		test(`one that answers ${status} shows how the request stands`, async () => {
			let state = OAuthSetupState.Pending;
			open({
				view: async () => ok(authorizationOf({ state })),
				decide: async () => {
					state = OAuthSetupState.Ended;
					return refused(status, "oauth_request_answered");
				},
			});
			await button("Deny").click();
			await expect.element(alert()).toHaveTextContent("Request ended");
			await expect.element(button("Deny")).not.toBeInTheDocument();
		});
	}

	for (const [who, session] of [
		["signed in", {}],
		["signed out", signedOut],
	] as const) {
		test(`one that did not go through says why, ${who}`, async () => {
			open({ decide: async () => slowly({ ok: false }), ...session });
			await enter("Deny");
			await expect
				.element(alert())
				.toHaveTextContent("Bencher could not be reached. Try again.");
			await expect.element(button("Deny")).toBeEnabled();
			await expect.element(button("Deny")).toHaveFocus();
		});
	}
});

// Kills a request of another app, or a plain sign-in of the CLI, told as
// answered, and one whose code page says that it is a setup.
test("a request with no setup opens on its own page", async () => {
	const { setup: _, ...plain } = authorizationOf();
	const effects = open({
		view: async () => ok(plain),
		options: async () => refused(404, "oauth_request_not_found"),
	});
	await goesOnce(effects.replace, `/auth/authorize?request=${REQUEST}`);
	expect(effects.options).not.toHaveBeenCalled();
	expect(alert().query()).toBeNull();
});

// Kills an approval of a setup that says less than one of a plain sign-in.
test("the setup asks for the same as a plain sign-in", () => {
	expect(AS_YOU).toBe(scopeText(OAuthScope.User));
});

// Kills a different account that keeps the session, or loses the request.
test("Use a different account signs out, at the same request", async () => {
	const effects = open();
	await button("Use a different account").click();
	expect(effects.signOut).toHaveBeenCalledOnce();
	await expect
		.element(page.getByRole("heading", { name: "Sign in to approve" }))
		.toHaveFocus();
	await expect
		.element(page.getByRole("link", { name: "Sign in", exact: true }))
		.toHaveAttribute("href", `/auth/login?authorization=${REQUEST}`);
	expect(said("signed in as")).toBeUndefined();
	expect(said("project")).toBe(PROPOSAL.name);
});
