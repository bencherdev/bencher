import "@bencherdev/ui/styles.css";
import Menu, { MenuItemRadio } from "@bencherdev/ui/Menu";
import { For, type JSX, Show, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, test } from "vitest";
import { page, userEvent } from "vitest/browser";

const ITEMS = ["main", "feature-simd", "release"];

let dispose: (() => void) | undefined;
const picked: string[] = [];

const mount = ({
	search = false,
	more,
	align,
	at,
	items = () => ITEMS,
}: {
	search?: boolean;
	more?: number;
	align?: "start" | "end";
	/** Where the control is on the page. */
	at?: () => JSX.CSSProperties;
	items?: () => string[];
} = {}) => {
	picked.length = 0;
	const root = document.createElement("div");
	document.body.append(root);
	dispose = render(() => {
		const [open, setOpen] = createSignal(false);
		const [value, setValue] = createSignal("feature-simd");
		let anchor: HTMLButtonElement | undefined;
		return (
			<>
				<span style={{ position: "relative", ...at?.() }}>
					<button
						ref={anchor}
						type="button"
						aria-haspopup="menu"
						aria-expanded={open()}
						onClick={() => setOpen(!open())}
					>
						Branch
					</button>
					<Show when={open()}>
						<Menu
							label="Branch"
							anchor={anchor}
							onClose={() => setOpen(false)}
							more={more}
							{...(align && { align })}
							header={
								search ? (
									<input type="search" aria-label="Search branches" />
								) : undefined
							}
						>
							<For each={items()}>
								{(item) => (
									<MenuItemRadio
										checked={item === value()}
										onSelect={() => {
											picked.push(item);
											setValue(item);
											setOpen(false);
										}}
									>
										{item}
									</MenuItemRadio>
								)}
							</For>
						</Menu>
					</Show>
				</span>
				<button type="button">Elsewhere</button>
			</>
		);
	}, root);
};

const trigger = () => page.getByRole("button", { name: "Branch" });
const item = (name: string) => page.getByRole("menuitemradio", { name });

const menuBox = () =>
	(document.querySelector(".ui-menu") as HTMLElement).getBoundingClientRect();

/** The sides of the screen the open menu is past, and by how much. */
const past = () => {
	const { left, top, right, bottom } = menuBox();
	const { clientWidth, clientHeight } = document.documentElement;
	return Object.entries({
		left: -left,
		top: -top,
		right: right - clientWidth,
		bottom: bottom - clientHeight,
	}).filter(([, by]) => by > 0);
};

afterEach(async () => {
	dispose?.();
	document.body.replaceChildren();
	await page.viewport(414, 896);
});

// Kills a menu that opens without the focus, or on its first item rather than the current one.
test("opening focuses the checked item", async () => {
	mount();
	await trigger().click();
	await expect
		.element(page.getByRole("menu", { name: "Branch" }))
		.toBeVisible();
	await expect.element(item("feature-simd")).toHaveFocus();
	await expect.element(item("feature-simd")).toBeChecked();
});

// Kills arrows that stop at the ends, Home and End that do nothing, and a
// choice by keyboard that leaves the focus on nothing.
test("the arrow keys wrap, Enter chooses, and the focus returns to the trigger", async () => {
	mount();
	await trigger().click();

	await userEvent.keyboard("{ArrowDown}");
	await expect.element(item("release")).toHaveFocus();
	await userEvent.keyboard("{ArrowDown}");
	await expect.element(item("main")).toHaveFocus();
	await userEvent.keyboard("{ArrowUp}");
	await expect.element(item("release")).toHaveFocus();
	await userEvent.keyboard("{Home}");
	await expect.element(item("main")).toHaveFocus();
	await userEvent.keyboard("{End}");
	await expect.element(item("release")).toHaveFocus();
	await userEvent.keyboard("{Enter}");

	expect(picked).toEqual(["release"]);
	await expect.element(page.getByRole("menu")).not.toBeInTheDocument();
	await expect.element(trigger()).toHaveFocus();
});

// Kills a menu that stops with no word of the rest, a count without its
// thousands grouped, and a count the keys can land on or choose.
test("a menu that holds more says how many, in an item no key reaches", async () => {
	mount({ more: 1234 });
	await trigger().click();
	const rest = page.getByRole("menuitem", { name: "1,234 more" });
	await expect.element(rest).toBeDisabled();
	await userEvent.keyboard("{End}");
	await expect.element(item("release")).toHaveFocus();
	await userEvent.keyboard("{ArrowDown}");
	await expect.element(item("main")).toHaveFocus();
});

// Kills a "0 more" left in a menu that shows every choice.
test("a menu that shows every choice says nothing more", async () => {
	mount({ more: 0 });
	await trigger().click();
	await expect.element(item("main")).toBeVisible();
	expect(page.getByRole("menuitem").elements()).toHaveLength(0);
});

// Kills a menu Escape cannot close, or that drops the focus when it closes.
test("Escape closes the menu and returns the focus", async () => {
	mount();
	await trigger().click();
	await userEvent.keyboard("{Escape}");

	await expect.element(page.getByRole("menu")).not.toBeInTheDocument();
	await expect.element(trigger()).toHaveFocus();
	expect(picked).toEqual([]);
});

// Kills a menu Tab leaves open behind the focus as it moves on.
test("Tab closes the menu and moves on", async () => {
	mount();
	await trigger().click();
	await userEvent.keyboard("{Tab}");

	await expect.element(page.getByRole("menu")).not.toBeInTheDocument();
	expect(picked).toEqual([]);
});

// Kills a menu that stays open over the page, and one its own trigger cannot close.
test("a press outside closes it, and the trigger toggles it", async () => {
	mount();
	await trigger().click();
	await page.getByRole("button", { name: "Elsewhere" }).click();
	await expect.element(page.getByRole("menu")).not.toBeInTheDocument();

	await trigger().click();
	await expect.element(page.getByRole("menu")).toBeVisible();
	await trigger().click();
	await expect.element(page.getByRole("menu")).not.toBeInTheDocument();
});

// Kills a search box that does not get the focus, and arrows that cannot leave it.
test("with a search box, it takes the focus and the arrows step into the items", async () => {
	mount({ search: true });
	await trigger().click();
	await expect
		.element(page.getByRole("searchbox", { name: "Search branches" }))
		.toHaveFocus();

	await userEvent.keyboard("{ArrowDown}");
	await expect.element(item("main")).toHaveFocus();
	await userEvent.keyboard("{ArrowUp}");
	await userEvent.keyboard("{ArrowUp}");
	await expect.element(item("feature-simd")).toHaveFocus();
});

describe("on the screen", () => {
	const at = (side: JSX.CSSProperties) => (): JSX.CSSProperties => ({
		position: "absolute",
		...side,
	});
	const control = () => trigger().element().getBoundingClientRect();
	const html = document.documentElement;
	afterEach(() => {
		html.removeAttribute("style");
		document.body.removeAttribute("style");
	});

	/** How far the menu stands from the side of its control that it lines up with. */
	const off = (align: "start" | "end") =>
		align === "start"
			? menuBox().left - control().left
			: menuBox().right - control().right;

	// Kills a menu past an edge of the screen, and one that leaves its control's side where it fits there.
	test.each([320, 390, 768, 1280])(
		"at %i px a menu is wholly on the screen at every edge, and at its control's side where it fits",
		async (width) => {
			await page.viewport(width, 700);
			html.style.scrollBehavior = "auto";
			const wide = width >= 768;
			for (const [align, side, fits] of [
				["start", { left: "12px" }, true],
				["start", { left: "45%" }, wide],
				["start", { right: "12px" }, false],
				["end", { left: "12px" }, false],
				["end", { left: "45%" }, wide],
				["end", { right: "12px" }, true],
			] as const) {
				for (const top of ["0", "660px"]) {
					mount({ align, at: at({ ...side, top }) });
					await trigger().click();
					const what = JSON.stringify({ align, ...side, top });
					expect(past(), what).toEqual([]);
					if (fits) {
						expect(off(align), what).toBeCloseTo(0);
					}
					dispose?.();
					document.body.replaceChildren();
				}
			}
		},
	);

	// Kills a menu that waits for the first notice of its size to be placed.
	test("a menu is in its place as it opens", async () => {
		await page.viewport(390, 700);
		mount({ at: at({ right: "12px", top: "0" }) });
		(trigger().element() as HTMLElement).click();
		expect(past()).toEqual([]);
		expect(scrollX).toBe(0);
	});

	// Kills a menu placed only as it opens, in width or in height.
	test("a menu open while the window changes its size stays wholly on the screen", async () => {
		await page.viewport(1280, 800);
		mount({ at: at({ left: "300px", top: "500px" }) });
		await trigger().click();
		expect(off("start")).toBeCloseTo(0);
		await page.viewport(390, 844);
		await expect.poll(past).toEqual([]);
		await page.viewport(844, 390);
		await expect.poll(past).toEqual([]);
		expect(off("start")).toBeCloseTo(0);
	});

	/** Opens a menu whose control is 500 px down a long page of this width. */
	const down = async (width: number, height: number, items = ITEMS) => {
		await page.viewport(width, height);
		document.body.style.height = "3000px";
		mount({ at: at({ left: "12px", top: "500px" }), items: () => items });
		await trigger().click();
		await expect.poll(past).toEqual([]);
	};
	const frames = async (count: number) => {
		for (let at = 0; at < count; at++) {
			await new Promise(requestAnimationFrame);
		}
	};
	/** The page's place, once it has stopped. */
	const rest = async () => {
		for (let was = Number.NaN; was !== scrollY; ) {
			was = scrollY;
			await frames(5);
		}
		return scrollY;
	};

	// Kills a smooth scroll to the menu, which a table that holds its rows in
	// place ends as the window changes its size.
	test("a menu is back on the screen when the page scrolls at the same resize", async () => {
		await down(390, 844);
		const hold = async () => {
			await frames(2);
			scrollBy({ top: 0, behavior: "instant" });
		};
		addEventListener("resize", hold, { once: true });
		await page.viewport(844, 390);
		await rest();
		expect(past()).toEqual([]);
	});

	// Kills a resize that takes the reader back to a menu scrolled away, as when
	// a phone hides its address bar, and one that never returns to a menu that
	// the reader has scrolled back to.
	test("a resize leaves the page where the reader scrolled it, until the menu is back in view", async () => {
		await down(390, 700);
		scrollTo({ top: 1200, behavior: "instant" });
		await frames(2);
		await page.viewport(390, 756);
		expect(await rest()).toBe(1200);

		scrollTo({ top: 0, behavior: "instant" });
		await frames(2);
		await page.viewport(390, 400);
		await rest();
		expect(past()).toEqual([]);
	});

	// Kills a menu that counts as scrolled away though a higher window shows it again.
	test("a menu that a higher window shows again stays on the screen", async () => {
		await down(390, 600);
		await rest();
		scrollTo({ top: 0, behavior: "instant" });
		await frames(2);
		expect(past()).not.toEqual([]);
		await page.viewport(390, 844);
		await rest();
		expect(past()).toEqual([]);
		await page.viewport(390, 400);
		await rest();
		expect(past()).toEqual([]);
	});

	// Kills a scroll into view, still under way, that counts as the reader's own.
	test("a menu still on its way into view as the window gets lower comes into view", async () => {
		await page.viewport(390, 844);
		document.body.style.height = "3000px";
		mount({ at: at({ left: "12px", top: "800px" }) });
		(trigger().element() as HTMLElement).click();
		await expect.poll(() => scrollY, { interval: 5 }).toBeGreaterThan(0);
		await page.viewport(390, 500);
		await rest();
		expect(past()).toEqual([]);
	});

	// Kills a menu that counts as scrolled away because the screen was too low for it.
	test("a menu taller than the screen is wholly on it again when there is room", async () => {
		const many = Array.from({ length: 12 }, (_, at) => `branch-${at}`);
		await down(390, 844, many);
		await page.viewport(844, 250);
		await rest();
		expect(menuBox().top).toBeCloseTo(0);
		scrollTo({ top: scrollY + 40, behavior: "instant" });
		await frames(2);
		await page.viewport(390, 844);
		await rest();
		expect(past()).toEqual([]);
	});

	// Kills a menu placed before what listens for the new width has moved its control.
	test("a menu follows a control that the new width moves", async () => {
		await page.viewport(1280, 844);
		const [side, setSide] = createSignal(at({ left: "12px" })());
		matchMedia("(max-width: 1000px)").addEventListener(
			"change",
			() => setSide(at({ left: "800px" })()),
			{ once: true },
		);
		mount({ at: side });
		await trigger().click();
		await page.viewport(900, 844);
		await expect.poll(() => control().left).toBe(800);
		await expect.poll(past).toEqual([]);
	});

	// Kills a menu placed only for the choices it opened with, when longer ones arrive.
	test("a menu that grows while it is open stays wholly on the screen", async () => {
		await page.viewport(390, 844);
		const [items, setItems] = createSignal(ITEMS);
		mount({ at: at({ left: "170px" }), items });
		await trigger().click();
		const { width } = menuBox();
		setItems([...ITEMS, "a-branch-with-a-name-longer-than-the-others"]);
		expect(menuBox().width).toBeGreaterThan(width);
		await expect.poll(past).toEqual([]);
	});

	// Kills a menu that keeps its least width on a screen with no room for it.
	test("a menu is no wider than the screen", async () => {
		await page.viewport(180, 700);
		mount();
		await trigger().click();
		expect(past()).toEqual([]);
	});
});
