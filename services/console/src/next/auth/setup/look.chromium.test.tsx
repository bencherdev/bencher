import "../page.css";
import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import { render } from "solid-js/web";
import { afterEach, describe, expect, test } from "vitest";
import { page } from "vitest/browser";
import {
	OAuthSetupState,
	RepositoryVisibility,
	SetupMatch,
	SetupPrivate,
	Visibility,
} from "../../../types/bencher";
import { axeInBothThemes } from "../../axe/scan";
import Frame from "../Frame";
import type { SetupEffects } from "./effects";
import Setup from "./Setup";
import {
	ACME,
	CODE,
	CODE_END,
	hostedAcme,
	GATEWAY,
	HELD,
	PRO_ACME,
	REQUEST,
	WIDGETS,
	authorizationOf,
	effectsOf,
	ok,
	optionsOf,
	privateOptions,
	projectOf,
	refused,
	repositoryOf,
} from "./testing";

const LONG = "acme-widgets-continuous-benchmarks-nightly";
const JAPANESE = "倉庫ルーティングの継続的な性能計測";
const WIDTHS = [360, 390, 1440];

let dispose: (() => void) | undefined;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	document.documentElement.removeAttribute(THEME_ATTRIBUTE);
});

const open = async (state: Partial<SetupEffects>, code?: string) => {
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	const stop = render(
		() => (
			<Frame>
				<Setup
					uuid={REQUEST}
					effects={effectsOf(state)}
					{...(code === undefined ? {} : { code })}
				/>
			</Frame>
		),
		root,
	);
	dispose = () => {
		stop();
		root.remove();
	};
	await expect.element(page.getByRole("heading", { level: 1 })).toBeVisible();
	await expect
		.element(page.getByText("Loading", { exact: true }))
		.not.toBeInTheDocument();
	await document.fonts.ready;
	return dispose;
};

const options = (answer: ReturnType<typeof optionsOf>) => ({
	options: async () => ok(answer),
});
const licensed = (privacy: SetupPrivate) => [hostedAcme(privacy)];
const approved = (device: string) => ({
	view: async () =>
		ok(
			authorizationOf(
				{ state: OAuthSetupState.Approved, code_expiration: CODE_END },
				device,
			),
		),
});

/** The states whose rows all stand in one place. */
const CHOICES: Record<string, Partial<SetupEffects>> = {
	"public repository": options(optionsOf()),
	"private repository": options(privateOptions()),
	"Acme is on Pro": options(
		privateOptions({
			organizations: [PRO_ACME],
			selected: { ...privateOptions().selected, pro: false },
		}),
	),
	"several remotes": options(
		optionsOf({
			repositories: [
				repositoryOf({ remotes: ["upstream"] }),
				repositoryOf({ repository: "https://github.com/ada/widgets" }),
			],
		}),
	),
	GitLab: options(
		privateOptions({
			repositories: [
				repositoryOf({
					repository: "https://gitlab.com/acme/widgets",
					github: false,
					visibility: RepositoryVisibility.Unknown,
					ci: false,
				}),
			],
			selected: {
				...privateOptions().selected,
				repository: "https://gitlab.com/acme/widgets",
			},
		}),
	),
	"no access": options(
		optionsOf({ no_access: ["acme-widgets"], selected: HELD }),
	),
	"nothing selected": options(
		optionsOf({
			projects: [
				projectOf({ repository: undefined, matched: SetupMatch.Workflow }),
			],
			selected: HELD,
		}),
	),
	"an existing project": options(
		optionsOf({
			organizations: [PRO_ACME],
			projects: [
				projectOf({
					uuid: GATEWAY,
					name: "gateway",
					visibility: Visibility.Private,
				}),
			],
			selected: { ...HELD, project: GATEWAY },
		}),
	),
	"checkout not finished": {
		view: async () => ok(authorizationOf({ state: OAuthSetupState.Checkout })),
		...options(privateOptions()),
	},
};

const HOSTED: Record<string, Partial<SetupEffects>> = {
	"no license, public repository": options(
		optionsOf({
			plans: false,
			organizations: licensed(SetupPrivate.Unavailable),
		}),
	),
	"no license, private repository": options(
		optionsOf({
			plans: false,
			organizations: licensed(SetupPrivate.Unavailable),
			selected: { ...HELD, organization: ACME, name: "widgets" },
		}),
	),
	"with a license": options(
		privateOptions({
			plans: false,
			organizations: licensed(SetupPrivate.Available),
			selected: { ...privateOptions().selected, pro: false },
		}),
	),
};

const OTHERS: Record<string, [Partial<SetupEffects>, string?]> = {
	"a long name": [
		options(
			optionsOf({
				repositories: [
					repositoryOf({
						repository:
							"https://github.com/acme-robotics/warehouse-routing-simulation",
					}),
				],
				no_access: [LONG],
				selected: HELD,
			}),
		),
	],
	"wide names": [
		options(
			optionsOf({
				repositories: [
					repositoryOf(),
					repositoryOf({ repository: "https://github.com/ada/widgets" }),
				],
				organizations: [
					{ ...PRO_ACME, name: "W".repeat(18) },
					{ ...PRO_ACME, uuid: GATEWAY, name: "W".repeat(18), slug: "w-2" },
				],
				new_name: JAPANESE,
				selected: { ...optionsOf().selected, name: JAPANESE },
			}),
		),
	],
	"signed out": [{ session: async () => undefined }],
	ended: [
		{
			view: async () => ok(authorizationOf({ state: OAuthSetupState.Ended })),
			options: async () => refused(404, "oauth_request_not_found"),
		},
	],
	"the code": [approved("build-box"), CODE],
	"the code, for a long device": [
		approved("a-very-long-device-name-that-nobody-would-type.local"),
		CODE,
	],
	"the code hidden": [approved("ada-mac")],
};

/** Every text that its own box cuts, and the page's scroll to the side. */
const cut = () => {
	const found: string[] = [];
	if (document.documentElement.scrollWidth > innerWidth) {
		found.push(`the page is ${document.documentElement.scrollWidth} wide`);
	}
	for (const element of document.querySelectorAll<HTMLElement>("main *")) {
		const { overflowX } = getComputedStyle(element);
		const reads = [...element.childNodes].some(
			(node) => node.nodeType === Node.TEXT_NODE && node.textContent?.trim(),
		);
		if (!reads || element.closest(".sr-only, option")) {
			continue;
		}
		const { left, right } = element.getBoundingClientRect();
		const clips =
			overflowX !== "visible" && element.scrollWidth > element.clientWidth;
		// A device's name can be longer than its row, and its title has it whole.
		const isWhole = element.title === element.textContent;
		if ((clips && !isWhole) || left < 0 || right > innerWidth) {
			found.push(element.textContent ?? "");
		}
	}
	return found;
};

/** Where each row and button starts, in whole pixels. */
const places = () =>
	[
		...document.querySelectorAll<HTMLElement>(".kv > dt, .au-row > .ui-button"),
	].map((element) => {
		const box = (element.closest(".kv") ?? element).getBoundingClientRect();
		return `${element.firstChild?.textContent} ${Math.round(box.top + scrollY)}`;
	});

const inBothThemes = async (check: (theme: string) => Promise<void>) => {
	for (const theme of ["light", "dark"]) {
		document.documentElement.setAttribute(THEME_ATTRIBUTE, theme);
		await check(theme);
	}
};

describe("the look", () => {
	// Kills a page that a narrow phone cuts, in any state or theme.
	for (const width of WIDTHS) {
		test(`nothing is cut at ${width}`, async () => {
			await page.viewport(width, 900);
			const states = [
				...Object.entries({ ...CHOICES, ...HOSTED }).map(
					([name, effects]) => [name, effects, undefined] as const,
				),
				...Object.entries(OTHERS).map(
					([name, [effects, code]]) => [name, effects, code] as const,
				),
			];
			await inBothThemes(async (theme) => {
				for (const [name, effects, code] of states) {
					const close = await open(effects, code);
					expect(cut(), `${name} ${theme}`).toEqual([]);
					close();
				}
			});
		});

		// Kills a plan card that hides a price, or shows it on half a line.
		test(`both prices are there in full at ${width}`, async () => {
			await page.viewport(width, 900);
			await open(options(privateOptions()));
			for (const price of ["$0 a month", "$100 a month"]) {
				const line = page.getByText(price, { exact: true });
				await expect.element(line).toBeVisible();
				const element = line.element() as HTMLElement;
				const range = document.createRange();
				range.selectNodeContents(element);
				expect(range.getClientRects(), price).toHaveLength(1);
				const card = element.closest("label")?.getBoundingClientRect();
				const text = range.getBoundingClientRect();
				expect(text.right).toBeLessThanOrEqual(card?.right ?? 0);
				expect(text.left).toBeGreaterThanOrEqual(card?.left ?? 0);
			}
		});

		// Kills a state that moves a control under the person's finger.
		test(`no choice moves another row at ${width}`, async () => {
			await page.viewport(width, 900);
			for (const states of [CHOICES, HOSTED]) {
				let first: string[] | undefined;
				for (const [name, effects] of Object.entries(states)) {
					const close = await open(effects);
					first ??= places();
					expect(first.length).toBeGreaterThan(5);
					expect(places(), name).toEqual(first);
					close();
				}
			}
		});
	}

	// Kills a wide screen with the code below the steps, and a phone with it
	// above or beside them.
	test("the code is beside the steps, and below them on a phone", async () => {
		for (const width of WIDTHS) {
			await page.viewport(width, 900);
			const close = await open(approved("build-box"), CODE);
			const steps = document.querySelector("ol")?.getBoundingClientRect();
			const code = page
				.getByRole("heading", { name: "Code for build-box" })
				.element()
				.getBoundingClientRect();
			if (width === 1440) {
				expect(code.left).toBeGreaterThan(steps?.right ?? 0);
				expect(code.top).toBeLessThan(steps?.bottom ?? 0);
			} else {
				expect(code.top).toBeGreaterThanOrEqual(steps?.bottom ?? 0);
				// The command has the box's whole width, over its button.
				const command = page.getByText(CODE).element().getBoundingClientRect();
				const copy = page
					.getByRole("button", { name: "Copy the command" })
					.element()
					.getBoundingClientRect();
				expect(copy.top).toBeGreaterThanOrEqual(command.bottom);
				expect(copy.width).toBe(command.width);
			}
			close();
		}
	});

	// Kills a name that the select cuts with nowhere to read it whole, and one
	// that stands twice where it fits.
	test("only a name that the select cuts is in its line too", async () => {
		for (const [width, name, isCut] of [
			[360, "widgets", false],
			[360, "acme-widgets-bench", false],
			[360, JAPANESE, true],
			[360, "W".repeat(18), true],
			[360, "MMMMMMMM-WWWWWWWW", true],
			[360, LONG, true],
			[1440, LONG, true],
			[1440, "acme-widgets-bench", false],
		] as const) {
			await page.viewport(width, 900);
			const close = await open(
				options(
					optionsOf({
						new_name: name,
						selected: { ...optionsOf().selected, name },
					}),
				),
			);
			const select = page.getByRole("combobox", { name: "Project" });
			await expect
				.element(select)
				.toHaveAccessibleDescription(
					isCut ? `${name} · New in Acme` : "New in Acme",
				);
			close();
		}
	});

	// Kills a name that stays cut in a window that was made narrow.
	test("the line follows the width", async () => {
		const name = JAPANESE.slice(0, 11);
		await page.viewport(1440, 900);
		await open(
			options(
				optionsOf({
					new_name: name,
					selected: { ...optionsOf().selected, name },
				}),
			),
		);
		const select = page.getByRole("combobox", { name: "Project" });
		await expect.element(select).toHaveAccessibleDescription("New in Acme");
		await page.viewport(360, 900);
		await expect
			.element(select)
			.toHaveAccessibleDescription(`${name} · New in Acme`);
	});

	// Kills a state that covers the name of its step.
	test("no state stands over its step's name", async () => {
		for (const width of WIDTHS) {
			await page.viewport(width, 900);
			for (const device of ["build-box", "a-device".repeat(8)]) {
				const close = await open(approved(device), CODE);
				for (const step of document.querySelectorAll("ol > li")) {
					const name = step.querySelector(".su-name")?.getBoundingClientRect();
					const state = step
						.querySelector(".su-state")
						?.getBoundingClientRect();
					expect(state?.top).toBeGreaterThanOrEqual(
						Math.floor(name?.bottom ?? 0),
					);
				}
				close();
			}
		}
	});

	// Kills a name, a role, or a contrast that a reader cannot use.
	for (const [name, effects, code] of [
		["the choices", options(privateOptions()), undefined],
		["nothing selected", CHOICES["nothing selected"] ?? {}, undefined],
		["no license", HOSTED["no license, private repository"] ?? {}, undefined],
		["the end", OTHERS.ended?.[0] ?? {}, undefined],
		["the code", approved("build-box"), CODE],
		["the hidden code", approved("ada-mac"), undefined],
	] as const) {
		test(`${name} passes axe in both themes`, async () => {
			await axeInBothThemes(() => open(effects, code), [1280, 390, 360]);
		});
	}
});

// Kills styles of the setup that reach the consent page of an outside app.
test("the setup's styles leave the rest of the design system as it is", async () => {
	const token = () => {
		const banner = document.createElement("div");
		banner.className = "ui-banner";
		banner.dataset.status = "warning";
		document.body.append(banner);
		const { color, padding } = getComputedStyle(banner);
		banner.remove();
		return { color, padding };
	};
	const before = token();
	await open(options(optionsOf({ projects: [projectOf({ uuid: WIDGETS })] })));
	expect(token()).toEqual(before);
});
