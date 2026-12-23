// A classic page's sheets: Bulma and the page's own, then the public bar's.
import "../../styles/styles.scss";
import "./public-bar.css";
import { render } from "solid-js/web";
import { afterEach, describe, expect, test, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import { DESKTOP, PHONE, axeInBothThemes } from "../axe/scan";
import { THEME_KEY } from "../theme";
import { shownText } from "../ui/testing";
import PublicBar, { type PublicBarProps } from "./PublicBar";

const html = document.documentElement;

let dispose: (() => void) | undefined;

/**
 * The bar as a classic page draws it, for a reader the page's head marked
 * signed in or not, in a build with this Sentry DSN.
 */
const mount = (
	props: PublicBarProps & { signedIn?: boolean } = {},
	dsn = "https://key@sentry.example/1",
) => {
	vi.stubEnv("PUBLIC_SENTRY_DSN", dsn);
	const { signedIn, ...bar } = props;
	html.toggleAttribute("data-reader", signedIn === true);
	const root = document.createElement("div");
	root.id = "public-bar";
	root.className = "console";
	document.body.append(root);
	dispose = render(() => <PublicBar {...bar} />, root);
	return root;
};

/** What the bar shows a reader, each control by its name, in order. */
const held = (root: HTMLElement) =>
	[...root.querySelectorAll<HTMLElement>(".bar a, .bar button")]
		.filter(
			(control) => control.checkVisibility() && !control.closest("[popover]"),
		)
		.map((control) => control.getAttribute("aria-label") ?? shownText(control));

/** The bar's controls a reader can see that are drawn outside it. */
const strays = (root: HTMLElement) => {
	const bar = root.querySelector(".bar")?.getBoundingClientRect();
	return [...root.querySelectorAll<HTMLElement>(".bar a, .bar button")]
		.filter((control) => {
			if (!control.checkVisibility() || control.closest("[popover]")) {
				return false;
			}
			const { top, bottom, left, right } = control.getBoundingClientRect();
			return (
				top < (bar?.top ?? 0) ||
				bottom > (bar?.bottom ?? 0) ||
				left < (bar?.left ?? 0) ||
				right > (bar?.right ?? 0)
			);
		})
		.map((control) => control.getAttribute("aria-label") ?? shownText(control));
};

/** The site links the menu holds, and the theme toggle. */
const menuHeld = (root: HTMLElement) =>
	[...root.querySelectorAll<HTMLElement>("[popover] a, [popover] button")]
		.filter((control) => control.checkVisibility())
		.map((control) => control.getAttribute("aria-label") ?? shownText(control));

const current = (root: HTMLElement) =>
	[...root.querySelectorAll('.bar [aria-current="page"]')]
		.filter((link) => link.checkVisibility())
		.map((link) => shownText(link));

afterEach(() => {
	vi.unstubAllEnvs();
	dispose?.();
	document.body.replaceChildren();
	html.removeAttribute("data-theme");
	html.removeAttribute("data-reader");
	localStorage.clear();
});

describe("wide", () => {
	// Kills a signed out bar that drops a site link, GitHub, the theme toggle,
	// or Sign up, draws them out of order, shows Feedback or an avatar to no
	// one, shows the phone's menu button, or outgrows the narrowest wide screen.
	test.each([768, 1280])(
		"signed out at %i px, the bar holds the site links, GitHub, the theme toggle, Sign in, and Sign up",
		async (width) => {
			await page.viewport(width, 800);
			const root = mount();

			expect(held(root)).toEqual([
				"Bencher, home",
				"Docs",
				"Explore",
				"Pricing",
				"GitHub",
				"Switch between light and dark",
				"Sign in",
				"Sign up",
			]);
			expect(strays(root)).toEqual([]);
		},
	);

	// Kills a Sign up as loud as the page's one primary action, a Sign in
	// that is not the quieter of the two, and either landing anywhere but the door.
	test("Sign in is a secondary button, Sign up a muted one, and both open the door", async () => {
		await page.viewport(1280, 800);
		mount();

		const signIn = page.getByRole("link", { name: "Sign in" }).element();
		const signUp = page.getByRole("link", { name: "Sign up" }).element();
		expect(signIn.getAttribute("href")).toBe("/auth/login");
		expect(signUp.getAttribute("href")).toBe("/auth/signup");
		expect(signIn.getAttribute("data-variant")).toBe("secondary");
		expect(signUp.getAttribute("data-variant")).toBe("muted");
	});

	// Kills a signed in bar that still asks the reader to sign in, drops
	// Feedback or the avatar, or draws Feedback anywhere but before the avatar.
	test.each([768, 1280])(
		"signed in at %i px, Feedback and the avatar take the place of Sign in and Sign up",
		async (width) => {
			await page.viewport(width, 800);
			const root = mount({ signedIn: true });

			expect(held(root)).toEqual([
				"Bencher, home",
				"Docs",
				"Explore",
				"Pricing",
				"GitHub",
				"Switch between light and dark",
				"Feedback",
				"Account",
			]);
			expect(strays(root)).toEqual([]);
		},
	);

	// Kills a build with nowhere to send feedback that still offers it.
	test("a build with no Sentry DSN draws no Feedback", async () => {
		await page.viewport(1280, 800);
		const root = mount({ signedIn: true }, "");

		expect(held(root)).not.toContain("Feedback");
	});

	// Kills an avatar that leads anywhere but the reader's console.
	test("the avatar opens the console", async () => {
		await page.viewport(1280, 800);
		mount({ signedIn: true });

		const avatar = page.getByRole("link", { name: "Account" }).element();
		expect(avatar.getAttribute("href")).toBe("/console");
		const { width, height } = avatar.getBoundingClientRect();
		expect([width, height]).toEqual([32, 32]);
	});

	// Kills a site link marked current on another section's page, or none
	// marked on its own.
	test.each([
		["docs", ["Docs"]],
		["explore", ["Explore"]],
		["pricing", ["Pricing"]],
		[undefined, []],
	] as const)(
		"on a %s page, the current site link is %j",
		async (site, links) => {
			await page.viewport(1280, 800);
			const root = mount({ current: site });

			expect(current(root)).toEqual(links);
		},
	);

	// Kills a Docs link that leaves a translated page for the English docs, in
	// the bar or in the phone's menu, and one that moves another site link.
	test("on a page in German, both Docs links lead to the German docs", async () => {
		await page.viewport(1280, 800);
		const root = mount({ docs: "/de/docs/" });

		const links = (within: string) =>
			[...root.querySelectorAll(`${within} a[href^="/"]`)].map((link) =>
				link.getAttribute("href"),
			);
		const site = ["/de/docs/", "/explore/", "/pricing/"];
		expect(links(".sitelinks")).toEqual(site);
		expect(links("#site-menu")).toEqual(site);
	});

	// Kills a GitHub link that replaces the page, and one that tells GitHub
	// where the reader came from.
	test("GitHub opens the repository in a new tab", async () => {
		await page.viewport(1280, 800);
		mount();

		const github = page.getByRole("link", { name: "GitHub" }).element();
		expect(github.getAttribute("href")).toBe(
			"https://github.com/bencherdev/bencher",
		);
		expect(github.getAttribute("target")).toBe("_blank");
		expect(github.getAttribute("rel")).toBe("noreferrer");
	});

	// Kills a toggle that does not switch the page or forgets the choice, and
	// a wordmark that keeps the other theme's colors.
	test("the theme toggle switches the page, keeps the choice, and swaps the wordmark", async () => {
		await page.viewport(1280, 800);
		html.setAttribute("data-theme", "dark");
		const root = mount();
		const drawn = () =>
			[...root.querySelectorAll<HTMLImageElement>(".brand img")]
				.filter((image) => image.checkVisibility())
				.map((image) => new URL(image.src).pathname);

		expect(drawn()).toEqual(["/wordmark-dark.svg"]);
		await page
			.getByRole("button", { name: "Switch between light and dark" })
			.click();

		expect(html.getAttribute("data-theme")).toBe("light");
		expect(localStorage.getItem(THEME_KEY)).toBe("light");
		expect(drawn()).toEqual(["/wordmark-light.svg"]);
	});
});

describe("search", () => {
	// Kills a docs bar without its search field, with it out of place, or
	// grown past the narrowest wide screen, signed in or not.
	test.each([
		[768, false],
		[1280, false],
		[768, true],
		[1280, true],
	])(
		"at %i px, signed in %s, the search field follows the site links",
		async (width, signedIn) => {
			await page.viewport(width, 800);
			const root = mount({ search: "Search", signedIn });
			const controls = held(root);
			expect(controls.slice(0, 5)).toEqual([
				"Bencher, home",
				"Docs",
				"Explore",
				"Pricing",
				"Search",
			]);
			expect(strays(root)).toEqual([]);
		},
	);

	// Kills a phone bar that the search pushes past the screen's edge, down to
	// the narrowest phone and beside a scrollbar, or that drops Sign up where it fits.
	test.each([
		[390, 0, false],
		[390, 15, false],
		[375, 0, false],
		[360, 0, false],
		[320, 0, false],
		[375, 0, true],
		[320, 0, true],
	])(
		"at %i px less a %i px scrollbar, signed in %s, every control fits beside the search",
		async (width, scrollbar, signedIn) => {
			await page.viewport(width, 700);
			const root = mount({ search: "Search", signedIn });
			root.style.width = `${width - scrollbar}px`;

			const bar = root.querySelector(".bar") as HTMLElement;
			expect(bar.scrollWidth).toBeLessThanOrEqual(bar.clientWidth);
			expect(strays(root)).toEqual([]);
			expect(held(root)).toEqual([
				"Bencher, home",
				"Search",
				...(signedIn
					? ["Feedback", "Menu", "Account"]
					: ["Menu", "Sign in", ...(width >= 360 ? ["Sign up"] : [])]),
			]);
		},
	);

	// Kills a page with no search drawn one, a `/` that opens nothing, and a
	// `/` taken from a reader typing in a field.
	test("/ opens the search, except while typing", async () => {
		await page.viewport(1280, 800);
		const plain = mount();
		expect(held(plain)).not.toContain("Search");
		dispose?.();
		document.body.replaceChildren();
		mount({ search: "Search" });
		const field = document.createElement("input");
		document.body.append(field);
		field.focus();
		await userEvent.keyboard("/");
		expect(field.value).toBe("/");
		expect(document.querySelector("dialog")).toBeNull();
		field.blur();
		await userEvent.keyboard("/");
		await expect
			.element(page.getByRole("combobox", { name: "Search" }))
			.toHaveFocus();
	});

	// Kills a search field named in English on another locale's page, and a
	// search box on the page that opens nothing.
	test("the field speaks the page's language, and a search box on the page opens it", async () => {
		await page.viewport(1280, 800);
		const root = mount({ search: "Suchen" });
		expect(held(root)).toContain("Suchen");
		expect(root.querySelector(".barsearch-label")?.textContent).toBe("Suchen");
		const box = document.createElement("button");
		box.dataset.searchOpen = "";
		box.textContent = "Suchen";
		document.body.append(box);
		box.click();
		await expect
			.element(page.getByRole("combobox", { name: "Search" }))
			.toHaveFocus();
	});
});

describe("on a classic page", () => {
	// Kills a bar that Bulma's element rules reach into: buttons stripped of
	// their border and padding, links in Bulma's color, an icon drawn at the
	// size of its view box, and Bulma's focus ring in place of the console's.
	test("Bulma's element rules do not reach into the bar", async () => {
		await page.viewport(1280, 800);
		html.setAttribute("data-theme", "dark");
		const root = mount();
		const tokens = getComputedStyle(html);
		const style = (element: Element) => getComputedStyle(element);

		/** The color a token resolves to, as the browser computes it. */
		const color = (token: string) => {
			const swatch = document.createElement("span");
			swatch.style.color = tokens.getPropertyValue(token);
			root.append(swatch);
			return style(swatch).color;
		};

		const signIn = page.getByRole("link", { name: "Sign in" }).element();
		expect(style(signIn).borderTopWidth).toBe("1px");
		expect(style(signIn).paddingLeft).toBe("14px");
		expect(style(signIn).color).toBe(color("--color-text-primary"));
		const signUp = page.getByRole("link", { name: "Sign up" }).element();
		expect(style(signUp).backgroundColor).toBe(color("--color-accent-muted"));
		const toggle = page
			.getByRole("button", { name: "Switch between light and dark" })
			.element();
		expect(style(toggle).borderTopWidth).toBe("1px");
		const { width, height } = toggle.getBoundingClientRect();
		expect([width, height]).toEqual([36, 36]);
		const docs = page.getByRole("link", { name: "Docs" }).element();
		expect(style(docs).color).toBe(color("--color-text-muted"));

		for (const icon of root.querySelectorAll<SVGElement>(".bar .ui-icon")) {
			if (icon.checkVisibility()) {
				const { width, height } = icon.getBoundingClientRect();
				expect(width).toBe(height);
				expect(width).toBeLessThanOrEqual(24);
			}
		}

		(signIn as HTMLElement).focus();
		await userEvent.keyboard("{Shift>}{Tab}{/Shift}");
		await userEvent.keyboard("{Tab}");
		await expect.element(signIn).toHaveFocus();
		expect(style(signIn).outlineColor).toBe(color("--color-focus"));
		expect(style(signIn).outlineWidth).toBe("2px");
	});
});

describe("Feedback on a classic page", () => {
	// Kills a dialog whose fields Bulma lays out as its own: spaced below,
	// their labels in plain text.
	test("the dialog keeps the console's fields", async () => {
		await page.viewport(1280, 800);
		mount({ signedIn: true });

		await page.getByRole("button", { name: "Feedback", exact: true }).click();
		const dialog = page.getByRole("dialog", { name: "Send feedback" });
		await expect.element(dialog).toBeVisible();
		const label = dialog.element().querySelector(".flab");
		const field = label?.closest(".field");
		if (!(label && field)) {
			throw new Error("no labeled field");
		}
		expect(getComputedStyle(label).textTransform).toBe("uppercase");
		expect(getComputedStyle(field).display).toBe("flex");
		expect(getComputedStyle(field).marginBottom).toBe("0px");
	});
});

// Kills a bar, its phone menu, or its Feedback dialog that axe finds a fault in
// on a classic page, for a reader signed in or not.
describe("on a classic page, axe finds no fault", () => {
	const scan = (
		props: Parameters<typeof mount>[0],
		widths: number[],
		open?: () => Promise<void>,
	) =>
		axeInBothThemes(async () => {
			mount(props);
			await open?.();
			return () => {
				dispose?.();
				document.body.replaceChildren();
			};
		}, widths);

	test.each([false, true])("in the bar (signed in: %s)", async (signedIn) => {
		await scan({ signedIn, current: "docs" }, [DESKTOP, PHONE]);
	});

	// The menu folds at 767 px, which both themes are scanned at.
	test("in the phone's menu", async () => {
		await scan({ current: "docs" }, [767, PHONE], async () => {
			await page.getByRole("button", { name: "Menu" }).click();
			await expect
				.element(page.getByRole("link", { name: "Explore" }))
				.toBeVisible();
		});
	});

	test("in the Feedback dialog", async () => {
		await scan({ signedIn: true }, [DESKTOP, PHONE], async () => {
			await page.getByRole("button", { name: "Feedback", exact: true }).click();
			await expect
				.element(page.getByRole("dialog", { name: "Send feedback" }))
				.toBeVisible();
		});
	});
});

describe("narrow", () => {
	// Kills a phone bar that keeps the site links, GitHub, or the theme toggle
	// in the bar, drops the menu, or folds Sign up into the menu.
	test("signed out, the bar holds the wordmark, the menu, Sign in, and Sign up", async () => {
		await page.viewport(390, 844);
		const root = mount();

		expect(held(root)).toEqual(["Bencher, home", "Menu", "Sign in", "Sign up"]);
		expect(strays(root)).toEqual([]);
	});

	// Kills a phone bar that drops Feedback or the avatar for a signed in reader.
	test("signed in, the bar holds the wordmark, Feedback, the menu, and the avatar", async () => {
		await page.viewport(390, 844);
		const root = mount({ signedIn: true });

		expect(held(root)).toEqual([
			"Bencher, home",
			"Feedback",
			"Menu",
			"Account",
		]);
		expect(strays(root)).toEqual([]);
	});

	// Kills a 320 px bar whose controls outgrow it, so Sign up falls past the
	// screen's edge or a control drops under its 44 px target.
	test.each([
		[320, false],
		[320, true],
		[360, false],
	])(
		"at %i px (signed in: %s) every control fits and keeps its 44 px target",
		async (width, signedIn) => {
			await page.viewport(width, 700);
			const root = mount({ signedIn });

			const bar = root.querySelector(".bar") as HTMLElement;
			expect(bar.scrollWidth).toBeLessThanOrEqual(bar.clientWidth);
			expect(strays(root)).toEqual([]);
			for (const control of root.querySelectorAll<HTMLElement>(
				".bar a, .bar button",
			)) {
				if (control.checkVisibility() && !control.closest("[popover]")) {
					const name = control.getAttribute("aria-label") ?? shownText(control);
					const target = control.getBoundingClientRect();
					expect(target.height, name).toBeGreaterThanOrEqual(44);
					expect(target.width, name).toBeGreaterThanOrEqual(44);
				}
			}
		},
	);

	// Kills a menu that leaves out a site link, GitHub, or the theme toggle,
	// opens off the screen or over the bar, or marks no current page, and a
	// toggle in it that switches nothing.
	test("the menu holds the site links, GitHub, and the theme toggle, on screen under its button", async () => {
		await page.viewport(390, 844);
		const root = mount({ current: "pricing" });

		await page.getByRole("button", { name: "Menu" }).click();
		await expect
			.element(page.getByRole("link", { name: "Explore" }))
			.toBeVisible();

		expect(menuHeld(root)).toEqual([
			"Docs",
			"Explore",
			"Pricing",
			"GitHub",
			"Switch between light and dark",
		]);
		const marked = [
			...root.querySelectorAll('[popover] [aria-current="page"]'),
		].map((link) => shownText(link));
		expect(marked).toEqual(["Pricing"]);
		const bar = root.querySelector(".bar")?.getBoundingClientRect();
		const button = root.querySelector(".tools-menu")?.getBoundingClientRect();
		const menu = root.querySelector("[popover]")?.getBoundingClientRect();
		if (!(bar && button && menu)) {
			throw new Error("no bar, menu button, or menu");
		}
		expect(menu.top).toBeGreaterThanOrEqual(bar.bottom);
		expect(menu.top).toBeLessThanOrEqual(bar.bottom + 8);
		expect(menu.left).toBeLessThanOrEqual(button.left);
		expect(menu.right).toBeGreaterThanOrEqual(button.right);
		expect(menu.left).toBeGreaterThanOrEqual(0);
		expect(menu.right).toBeLessThanOrEqual(window.innerWidth);
		for (const control of root.querySelectorAll<HTMLElement>(
			"[popover] a, [popover] button",
		)) {
			const name = control.getAttribute("aria-label") ?? shownText(control);
			expect(
				control.getBoundingClientRect().height,
				name,
			).toBeGreaterThanOrEqual(44);
		}
		html.setAttribute("data-theme", "dark");
		await page
			.getByRole("button", { name: "Switch between light and dark" })
			.click();
		expect(html.getAttribute("data-theme")).toBe("light");
	});

	// Kills a menu the keyboard cannot enter, and an Escape that strands the
	// focus in the closed menu.
	test("the menu opens on Enter, Tab enters it, and Escape gives the focus back", async () => {
		await page.viewport(390, 844);
		mount();
		const menu = page.getByRole("button", { name: "Menu" });
		const docs = page.getByRole("link", { name: "Docs" });

		(menu.element() as HTMLElement).focus();
		await userEvent.keyboard("{Enter}");
		await expect.element(docs).toBeVisible();
		await userEvent.keyboard("{Tab}");
		await expect.element(docs).toHaveFocus();
		const shown = docs.element();
		await userEvent.keyboard("{Escape}");
		await expect.element(menu).toHaveFocus();
		expect(shown.checkVisibility()).toBe(false);
	});
});
