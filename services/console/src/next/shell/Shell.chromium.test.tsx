import "@bencherdev/ui/styles.css";
import "../styles/console.css";
import "../feedback/feedback.css";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { send } from "../feedback/send";
import type { Tab } from "../paths";
import { expectNameStartsWithText, shownText } from "../ui/testing";
import Shell from "./Shell";
import { centerCurrentTab } from "./scroll";

vi.mock("../feedback/send", () => ({ send: vi.fn(async () => {}) }));

let dispose: (() => void) | undefined;

/** Mounts the shell as a build with this Sentry DSN draws it. */
const mount = (tab: Tab = "runs", dsn = "https://key@sentry.example/1") => {
	vi.stubEnv("PUBLIC_SENTRY_DSN", dsn);
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<Shell
				slug="hashbrown"
				tab={tab}
				organization={{ name: "Pompeii LLC", uuid: "org-uuid" }}
				project="Hashbrown"
				alerts={1}
				user={{
					name: "Muriel Bagge",
					slug: "muriel-bagge",
				}}
			/>
		),
		root,
	);
	return root;
};

const size = (root: HTMLElement, selector: string) => {
	const box = root.querySelector(selector)?.getBoundingClientRect();
	return { width: box?.width ?? 0, height: box?.height ?? 0 };
};

/** What the bar shows a reader, each control by its name, in order. */
const held = (root: HTMLElement) =>
	[...root.querySelectorAll<HTMLElement>(".bar a, .bar button")]
		.filter((control) => control.checkVisibility())
		.map((control) => control.getAttribute("aria-label") ?? shownText(control));

/** The bar's controls a reader can see that are drawn outside it. */
const strays = (root: HTMLElement) => {
	const bar = root.querySelector(".bar")?.getBoundingClientRect();
	return [...root.querySelectorAll<HTMLElement>(".bar a, .bar button")]
		.filter((control) => {
			const { top, bottom } = control.getBoundingClientRect();
			return (
				control.checkVisibility() &&
				(top < (bar?.top ?? 0) || bottom > (bar?.bottom ?? 0))
			);
		})
		.map((control) => control.getAttribute("aria-label") ?? shownText(control));
};

const feedback = () =>
	page.getByRole("button", { name: "Feedback", exact: true });

/** The project and the organization that the open Feedback dialog attaches, as it labels each. */
const attached = async () => {
	await expect
		.element(page.getByRole("dialog", { name: "Send feedback" }))
		.toBeVisible();
	return [...document.querySelectorAll(".fb-ctx label")]
		.map((row) =>
			[".fb-k", ".fb-v"].map((part) => row.querySelector(part)?.textContent),
		)
		.filter(([label]) => label === "Project" || label === "Organization");
};

/** The wordmark images drawn, by path. */
const wordmark = (root: HTMLElement) =>
	[...root.querySelectorAll<HTMLImageElement>(".brand img")]
		.filter((image) => image.checkVisibility())
		.map((image) => new URL(image.src).pathname);

/** The drawn wordmark's box. */
const box = (root: HTMLElement) => {
	const shown = [...root.querySelectorAll(".brand img")].find((image) =>
		image.checkVisibility(),
	);
	const { width, height } = shown?.getBoundingClientRect() ?? {};
	return { width, height };
};

const html = document.documentElement;

afterEach(() => {
	vi.unstubAllEnvs();
	dispose?.();
	document.body.replaceChildren();
	html.removeAttribute("data-theme");
	localStorage.clear();
});

describe("narrow", () => {
	// Kills a phone bar that shows the project or the organization in place of
	// Bencher, keeps Docs or the theme toggle out of the menu, drops the bell or
	// the Feedback control, or draws Feedback anywhere but between the bell and the menu.
	test("the bar holds the wordmark, the bell, Feedback, the menu, and the avatar", async () => {
		await page.viewport(390, 844);
		const root = mount();

		expect(held(root)).toEqual([
			"Bencher, home",
			"1 active alert",
			"Feedback",
			"Menu",
			"Account",
		]);
		expect(strays(root)).toEqual([]);
		const bell = page.getByRole("link", { name: "1 active alert" });
		await expect.element(bell).toBeVisible();
		expectNameStartsWithText(bell.element());
	});

	// Kills a 320 px bar whose controls and gaps outgrow it, which squeezes the
	// bell under its target.
	test("at 320 px every control in the bar keeps its 44 px width", async () => {
		await page.viewport(320, 700);
		const root = mount();

		const bar = root.querySelector(".bar") as HTMLElement;
		expect(bar.scrollWidth).toBeLessThanOrEqual(bar.clientWidth);
		const controls = [
			...root.querySelectorAll<HTMLElement>(".bar a.bell, .bar button"),
		].filter((control) => control.checkVisibility());
		expect(controls.length).toBe(4);
		for (const control of controls) {
			expect(control.getBoundingClientRect().width).toBeGreaterThanOrEqual(44);
		}
	});

	// Kills touch targets under 44 px, in the bar, the open menu, and the tab
	// row, and a menu that opens off the screen, over the bar, or away from its
	// button, such as without its insets (it falls below the screen), at the
	// top (over the bar), or past the left edge.
	test("every control in the bar, the menu, and the tab row is a 44 px target, and the menu opens on screen under its button", async () => {
		await page.viewport(390, 844);
		const root = mount();
		await page.getByRole("button", { name: "Menu" }).click();
		await expect
			.element(page.getByRole("link", { name: "Docs" }))
			.toBeVisible();

		const bar = root.querySelector(".bar")?.getBoundingClientRect();
		const button = root.querySelector(".tools-menu")?.getBoundingClientRect();
		const menu = root.querySelector("#tools")?.getBoundingClientRect();
		if (!(bar && button && menu)) {
			throw new Error("no bar, menu button, or menu");
		}
		expect(menu.top).toBeGreaterThanOrEqual(bar.bottom);
		expect(menu.top).toBeLessThanOrEqual(bar.bottom + 8);
		expect(menu.left).toBeLessThanOrEqual(button.left);
		expect(menu.right).toBeGreaterThanOrEqual(button.right);
		expect(menu.left).toBeGreaterThanOrEqual(0);
		expect(menu.right).toBeLessThanOrEqual(window.innerWidth);
		expect(menu.bottom).toBeLessThanOrEqual(window.innerHeight);

		const targets = [
			...root.querySelectorAll(".bar a, .bar button, .tab"),
		].filter((control) => control.checkVisibility());
		expect(targets).toHaveLength(5 + 2 + 6);
		for (const control of targets) {
			const target = control.getBoundingClientRect();
			const name = control.getAttribute("aria-label") ?? shownText(control);
			expect(target.height, name).toBeGreaterThanOrEqual(44);
			expect(target.width, name).toBeGreaterThanOrEqual(44);
		}
	});

	// Kills a hit area that grows the wordmark, a narrow size given to one
	// theme's wordmark only, and a tab badge that crowds its tab.
	test("the wordmark and the tab badge keep their narrow sizes", async () => {
		await page.viewport(390, 844);
		const root = mount();

		expect(box(root)).toEqual({ width: 106, height: 20 });
		html.setAttribute("data-theme", "light");
		expect(box(root)).toEqual({ width: 106, height: 20 });
		expect(size(root, ".tab .badge").height).toBe(16);
	});

	// Kills a menu the keyboard cannot open or enter, an Escape that does not
	// close it or hand the focus back, which strands a reader in a hidden menu,
	// and a menu opened by script, whose button no longer reports it expanded.
	test("the menu opens on Enter and Space, Tab enters it, and Escape gives the focus back", async () => {
		await page.viewport(390, 844);
		mount();
		const menu = page.getByRole("button", { name: "Menu" });
		const docs = page.getByRole("link", { name: "Docs" });
		const toggle = page.getByRole("button", {
			name: "Switch between light and dark",
		});
		expect((menu.element() as HTMLButtonElement).popoverTargetElement).toBe(
			document.getElementById("tools"),
		);

		for (const key of ["{Enter}", " "]) {
			(menu.element() as HTMLElement).focus();
			await userEvent.keyboard(key);
			await expect.element(toggle).toBeVisible();
			await userEvent.keyboard("{Tab}");
			await expect.element(docs).toHaveFocus();
			await userEvent.keyboard("{Tab}");
			await expect.element(toggle).toHaveFocus();
			const shown = docs.element();
			await userEvent.keyboard("{Escape}");
			await expect.element(menu).toHaveFocus();
			expect(shown.checkVisibility()).toBe(false);
		}
	});

	// Kills a tab brought into view flush against the row's edge.
	test("a tab scrolled into view clears the row's edge", async () => {
		await page.viewport(390, 844);
		const root = mount();
		root.style.width = "200px";
		const tabs = root.querySelector<HTMLElement>(".tabs");
		const runs = page.getByRole("link", { name: "Runs" }).element();
		if (!tabs) {
			throw new Error("no tab row");
		}
		tabs.scrollLeft = tabs.scrollWidth;

		runs.scrollIntoView({ inline: "nearest", block: "nearest" });

		const gap =
			runs.getBoundingClientRect().left - tabs.getBoundingClientRect().left;
		expect(gap).toBeCloseTo(16, 0);
	});

	// Kills a scrolled row that leaves the current tab out of view, and one
	// centered against the page instead of the row.
	test("centering brings the current tab to the middle of the row", async () => {
		await page.viewport(390, 844);
		const root = mount("thresholds");
		root.style.width = "300px";
		root.style.paddingLeft = "40px";
		const tabs = root.querySelector<HTMLElement>(".tabs");
		expect(tabs && tabs.scrollWidth > tabs.clientWidth).toBe(true);

		centerCurrentTab(tabs ?? undefined);

		const row = tabs?.getBoundingClientRect();
		const current = tabs
			?.querySelector('[aria-current="page"]')
			?.getBoundingClientRect();
		const middle = (box?: DOMRect) => (box ? box.left + box.width / 2 : 0);
		expect(Math.abs(middle(current) - middle(row))).toBeLessThan(1);
	});
});

describe("wide", () => {
	// Kills a wide bar that loses the crumb, Docs, the theme toggle, or
	// Feedback, draws Docs and the toggle anywhere but in the bar, draws Feedback
	// anywhere but between the toggle and the avatar, shows the bell beside the
	// Alerts tab's count, or shows the phone's menu button.
	test("the bar holds the wordmark, the crumb, Docs, the theme toggle, Feedback, and the avatar", async () => {
		await page.viewport(1280, 800);
		const root = mount();

		expect(held(root)).toEqual([
			"Bencher, home",
			"Pompeii LLC / Hashbrown, switch project",
			"Docs",
			"Switch between light and dark",
			"Feedback",
			"Account",
		]);
		expect(strays(root)).toEqual([]);
		await expect
			.element(page.getByRole("link", { name: "Alerts 1 active" }))
			.toBeVisible();
	});

	// Kills a wordmark that follows the reader's system rather than the page's
	// theme, both drawn at once, or a theme with none.
	test("the wordmark follows the page's theme, set or toggled", async () => {
		await page.viewport(1280, 800);
		const root = mount();

		expect(wordmark(root)).toEqual(["/wordmark-dark.svg"]);
		html.setAttribute("data-theme", "light");
		expect(wordmark(root)).toEqual(["/wordmark-light.svg"]);
		html.setAttribute("data-theme", "dark");
		expect(wordmark(root)).toEqual(["/wordmark-dark.svg"]);
		await page
			.getByRole("button", { name: "Switch between light and dark" })
			.click();
		expect(wordmark(root)).toEqual(["/wordmark-light.svg"]);
	});

	// Kills a wordmark sized by its image, which moves the bar when the image
	// arrives, one a long name squeezes, and a theme swap that draws the other
	// wordmark at another size.
	test("the wordmark holds its size with no image yet, beside long names, and across a theme swap", async () => {
		await page.viewport(768, 800);
		const root = document.createElement("div");
		root.className = "console";
		document.body.append(root);
		dispose = render(
			() => (
				<Shell
					slug="hashbrown"
					tab="runs"
					organization={{ name: "Pompeii LLC ".repeat(4), uuid: "org-uuid" }}
					project={"Hashbrown ".repeat(12)}
					alerts={1}
				/>
			),
			root,
		);
		const reserved = { width: 150, height: 28.25 };

		expect(box(root)).toEqual(reserved);
		const images = [...root.querySelectorAll<HTMLImageElement>(".brand img")];
		for (const image of images) {
			image.removeAttribute("src");
		}
		await expect
			.poll(() =>
				images.every((image) => image.complete && !image.naturalWidth),
			)
			.toBe(true);
		expect(box(root)).toEqual(reserved);
		html.setAttribute("data-theme", "light");
		expect(box(root)).toEqual(reserved);
	});

	// Kills a long organization that leaves the project nothing, a short one cut
	// while the long one beside it has room, and a crumb that squeezes Docs.
	test("the crumb halves its room between two long names and keeps a short one whole, and Docs stays whole", async () => {
		await page.viewport(768, 800);
		const [organization, setOrganization] = createSignal("a".repeat(64));
		const root = document.createElement("div");
		root.className = "console";
		document.body.append(root);
		dispose = render(
			() => (
				<Shell
					slug="hashbrown"
					tab="runs"
					organization={{ name: organization(), uuid: "org-uuid" }}
					project={"Hashbrown ".repeat(7)}
				/>
			),
			root,
		);
		const part = (shell: string) =>
			root.querySelector(`.crumbbtn [data-shell="${shell}"]`) as HTMLElement;
		const width = (shell: string) => part(shell).getBoundingClientRect().width;
		const cut = (shell: string) => {
			const text = part(shell).querySelector(".ui-trunc > span") as HTMLElement;
			return text.scrollWidth > text.clientWidth;
		};

		expect(Math.abs(width("org") - width("project"))).toBeLessThan(1);
		expect(width("project")).toBeGreaterThan(0);
		setOrganization("Pompeii LLC");
		expect(cut("org")).toBe(false);
		expect(cut("project")).toBe(true);
		const docs = document.createRange();
		docs.selectNodeContents(root.querySelector(".docs") as Node);
		expect(docs.getClientRects()).toHaveLength(1);
	});

	// Kills a crumb whose name does not start with the names it shows, which
	// voice control and the label-in-name check read as written.
	test("the crumb's name starts with the organization and the project it shows", async () => {
		await page.viewport(1280, 800);
		const root = mount();

		expectNameStartsWithText(root.querySelector(".crumbbtn"));
	});

	// Kills a badge run into the tab's label ("Alerts1"): voice control and the
	// label-in-name check read the text as written, so the name must start with it.
	test("the Alerts tab's name starts with the text it shows", async () => {
		await page.viewport(1280, 800);
		const root = mount();

		const tab = root.querySelector('.tab[data-shell="alerts"]');
		expect(tab && shownText(tab)).toBe("Alerts 1");
		expectNameStartsWithText(tab);
	});
});

describe("an account page", () => {
	const mountAccount = () => {
		vi.stubEnv("PUBLIC_SENTRY_DSN", "https://key@sentry.example/1");
		const root = document.createElement("div");
		root.className = "console";
		document.body.append(root);
		dispose = render(
			() => (
				<Shell
					user={{
						name: "Muriel Bagge",
						slug: "muriel-bagge",
					}}
				/>
			),
			root,
		);
		return root;
	};

	// Kills a wordmark that, with no project remembered, leads to the
	// Organizations shortcut, which the app's router does not draw, or to a
	// user's Organizations when the reader is not yet known.
	test("with no project remembered, the wordmark leads to the reader's Organizations", () => {
		const brand = () => document.querySelector(".brand")?.getAttribute("href");
		mountAccount();
		expect(brand()).toBe("/console/users/muriel-bagge/organizations");
		dispose?.();
		document.body.replaceChildren();

		const root = document.createElement("div");
		document.body.append(root);
		dispose = render(() => <Shell />, root);
		expect(brand()).toBe("/console/organizations");
	});

	// Kills a Feedback that names a project or an organization on a page of neither.
	test("Feedback names no project and no organization", async () => {
		await page.viewport(1280, 800);
		mountAccount();
		await feedback().click();
		expect(await attached()).toEqual([]);
	});

	// Kills an account bar that draws a project's crumbs, bell, or tabs, or
	// that loses Account, Feedback, or the avatar.
	test("the bar reads Account in place of the crumbs, with no bell or tabs", async () => {
		await page.viewport(1280, 800);
		const root = mountAccount();

		expect(held(root)).toEqual([
			"Bencher, home",
			"Docs",
			"Switch between light and dark",
			"Feedback",
			"Account",
		]);
		const crumb = root.querySelector(".crumbtext");
		expect(crumb?.textContent).toBe("Account");
		expect(crumb?.checkVisibility()).toBe(true);
		expect(page.getByRole("navigation").query()).toBeNull();

		await page.viewport(390, 844);
		expect(crumb?.checkVisibility()).toBe(false);
		expect(held(root)).toEqual([
			"Bencher, home",
			"Feedback",
			"Menu",
			"Account",
		]);
		expect(strays(root)).toEqual([]);
	});
});

describe("an organization page", () => {
	const ORGANIZATION = { name: "Pompeii LLC", uuid: "o1", slug: "pompeii-llc" };
	const mountOrganization = (
		organization: { name: string; uuid: string; slug: string } | undefined,
	) => {
		vi.stubEnv("PUBLIC_SENTRY_DSN", "https://key@sentry.example/1");
		const root = document.createElement("div");
		root.className = "console";
		document.body.append(root);
		dispose = render(
			() => (
				<Shell
					org
					organization={organization}
					user={{
						name: "Muriel Bagge",
						slug: "muriel-bagge",
					}}
				/>
			),
			root,
		);
		return root;
	};

	// Kills an organization bar that draws a project's crumbs, bell, or tabs,
	// a crumb that does not open the switcher, and one that names a project.
	test("the crumb is the organization alone, with no bell or tabs", async () => {
		await page.viewport(1280, 800);
		const root = mountOrganization(ORGANIZATION);

		expect(held(root)).toEqual([
			"Bencher, home",
			"Pompeii LLC, switch project",
			"Docs",
			"Switch between light and dark",
			"Feedback",
			"Account",
		]);
		const crumb = page.getByRole("button", {
			name: "Pompeii LLC, switch project",
		});
		await expect.element(crumb).toHaveTextContent(/^Pompeii LLC$/);
		await expect.element(crumb).toHaveAttribute("aria-haspopup", "dialog");
		expect(page.getByRole("navigation").query()).toBeNull();
		expect(root.querySelector(".bell")).toBeNull();
	});

	// Kills a Feedback that names a project the page has not got, or that leaves
	// out the organization, on the screen or in what it sends.
	test("Feedback names the organization and sends it, and no project", async () => {
		await page.viewport(1280, 800);
		mountOrganization(ORGANIZATION);
		await feedback().click();
		expect(await attached()).toEqual([["Organization", "Pompeii LLC"]]);
		await page.getByRole("textbox", { name: "Message" }).fill("Queued forever");
		await page.getByRole("button", { name: "Send" }).click();
		expect(vi.mocked(send).mock.lastCall?.[1]).toMatchObject({
			organization: "pompeii-llc",
			slug: undefined,
		});
	});

	// Kills an Organization checkbox that leaves out something else.
	test("an unticked organization is not sent", async () => {
		await page.viewport(1280, 800);
		mountOrganization(ORGANIZATION);
		await feedback().click();
		await page.getByRole("checkbox", { name: /^Organization/ }).click();
		await page.getByRole("textbox", { name: "Message" }).fill("Queued forever");
		await page.getByRole("button", { name: "Send" }).click();
		expect(vi.mocked(send).mock.lastCall?.[0].off).toEqual(
			new Set(["organization"]),
		);
	});

	// Kills a server render that names an organization it cannot know yet.
	test("before the organization is known, the crumb holds its place", async () => {
		await page.viewport(1280, 800);
		const root = mountOrganization(undefined);
		const crumb = root.querySelector(".crumbbtn");
		expect(crumb?.getAttribute("aria-busy")).toBe("true");
		expect(crumb?.querySelector(".crumb-skel")).not.toBeNull();
	});
});

// Kills a tab row in the old order, a Runs tab that leads anywhere but the
// project root, and an Explore tab still at the root.
test("the tab row reads Explore, Runs, Alerts, Thresholds, Plots, Settings, with Runs at the project root", async () => {
	const root = mount("runs");
	const tabs = page.elementLocator(root).getByRole("navigation", {
		name: "Project",
	});
	const links = [...tabs.element().querySelectorAll<HTMLAnchorElement>("a")];
	expect(
		links.map((link) => [
			shownText(link).split(" ")[0],
			link.getAttribute("href"),
		]),
	).toEqual([
		["Explore", "/console/projects/hashbrown/explore"],
		["Runs", "/console/projects/hashbrown/"],
		["Alerts", "/console/projects/hashbrown/alerts"],
		["Thresholds", "/console/projects/hashbrown/thresholds"],
		["Plots", "/console/projects/hashbrown/plots"],
		["Settings", "/console/projects/hashbrown/settings"],
	]);
	expect(tabs.getByRole("link", { name: "Runs" }).element().ariaCurrent).toBe(
		"page",
	);
});

// Kills a Feedback control drawn by a build with no Sentry DSN to send to.
test("a build with no Sentry DSN draws no Feedback control", async () => {
	for (const width of [1280, 390]) {
		await page.viewport(width, 800);
		const root = mount("runs", "");
		expect(held(root)).not.toContain("Feedback");
		expect(root.querySelector(".fbbtn")).toBeNull();
		dispose?.();
		document.body.replaceChildren();
	}
});

// Kills a control that opens nothing, a dialog that loads but never shows, a
// button that does not report the dialog open, and a dialog that does not know
// the project, or names its organization twice.
test("Feedback opens the dialog, which names the project", async () => {
	await page.viewport(1280, 800);
	mount();
	const control = feedback();
	await expect.element(control).toHaveAttribute("aria-expanded", "false");

	await control.click();

	const dialog = page.getByRole("dialog", { name: "Send feedback" });
	await expect.element(dialog).toBeVisible();
	await expect.element(control).toHaveAttribute("aria-expanded", "true");
	expect(await attached()).toEqual([["Project", "Pompeii LLC / Hashbrown"]]);
	await page.getByRole("button", { name: "Cancel" }).click();
	await expect.element(dialog).not.toBeInTheDocument();
	await expect.element(control).toHaveAttribute("aria-expanded", "false");
	await expect.element(control).toHaveFocus();
});

// Kills a project with no row, or with an empty name in it, while a name is still loading.
test.each([
	["the slug", {}, "hashbrown"],
	["the project's name", { project: "Hashbrown" }, "Hashbrown"],
	[
		"the slug after the organization",
		{ organization: { name: "Pompeii LLC", uuid: "o1" } },
		"Pompeii LLC / hashbrown",
	],
])(
	"Feedback names a project by %s until the rest is known",
	async (_, known, name) => {
		await page.viewport(1280, 800);
		vi.stubEnv("PUBLIC_SENTRY_DSN", "https://key@sentry.example/1");
		const root = document.createElement("div");
		root.className = "console";
		document.body.append(root);
		dispose = render(
			() => <Shell slug="hashbrown" tab="runs" {...known} />,
			root,
		);
		await feedback().click();
		expect(await attached()).toEqual([["Project", name]]);
	},
);

// Kills room held for a count a project does not have, as an empty badge, a
// gap, or a padding, which leaves a gap before Thresholds; a count drawn
// anywhere but inline in the tab; and a badge sized by its digits, which moves
// the tabs after it whenever the count changes.
test("the Alerts tab holds no room without a count, and one width with any", async () => {
	for (const width of [1280, 390]) {
		await page.viewport(width, 800);
		const [alerts, setAlerts] = createSignal<number | undefined>();
		const root = document.createElement("div");
		root.className = "console";
		document.body.append(root);
		dispose = render(
			() => <Shell slug="hashbrown" tab="runs" alerts={alerts()} />,
			root,
		);
		const tab = () =>
			root.querySelector<HTMLElement>('.tab[data-shell="alerts"]');
		/** Where a tab's label is drawn. */
		const label = (name: string) => {
			const text = [...root.querySelectorAll(".tab")]
				.flatMap((each) => [...each.childNodes])
				.find(
					(node) =>
						node.nodeType === Node.TEXT_NODE && node.textContent === name,
				);
			if (!text) {
				throw new Error(`no ${name} tab`);
			}
			const range = document.createRange();
			range.selectNodeContents(text);
			return range.getBoundingClientRect();
		};
		/** The space from Alerts to Thresholds past the space from Runs to Alerts. */
		const room = () =>
			label("Thresholds").left -
			label("Alerts").right -
			(label("Alerts").left - label("Runs").right);

		expect(room(), `none at ${width}`).toBeCloseTo(0, 0);
		setAlerts(0);
		expect(room(), `0 at ${width}`).toBeCloseTo(0, 0);
		setAlerts(3);
		const counted = tab()?.getBoundingClientRect().width;
		expect(room(), `3 at ${width}`).toBeGreaterThan(16);
		for (const count of [12, 99, 100]) {
			setAlerts(count);
			expect(tab()?.getBoundingClientRect().width, `${count} at ${width}`).toBe(
				counted,
			);
		}
		dispose();
		document.body.replaceChildren();
	}
});

// Kills an empty badge drawn beside "Alerts" for a project with no alerts,
// and a count past 99 shown or named as anything but 99+, whose name then
// would not start with what the tab and the bell show.
test("the Alerts tab draws no badge without a count, and says 99+ past 99", async () => {
	await page.viewport(390, 800);
	const [alerts, setAlerts] = createSignal<number | undefined>();
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => <Shell slug="hashbrown" tab="runs" alerts={alerts()} />,
		root,
	);
	const tab = () => root.querySelector('.tab[data-shell="alerts"]');
	const shownBadge = () =>
		tab()
			?.querySelector(".badge")
			?.checkVisibility({ visibilityProperty: true }) ?? false;
	expect(shownBadge()).toBe(false);
	setAlerts(0);
	expect(shownBadge()).toBe(false);
	setAlerts(120);
	expect(shownBadge()).toBe(true);
	expect(shownText(tab() as Element)).toBe("Alerts 99+");
	expectNameStartsWithText(tab());
	expectNameStartsWithText(root.querySelector(".bell"));
});
