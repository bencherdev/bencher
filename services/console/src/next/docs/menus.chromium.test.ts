import "@bencherdev/ui/styles.css";
import "./docs.css";
import { afterEach, expect, test } from "vitest";
import { page, userEvent } from "vitest/browser";
import { menus } from "./menus";

/** A docs page's action whose control stands at `place`, with a menu of `count` items. */
const mount = (place: string, count = 9) => {
	const items = Array.from(
		{ length: count },
		(_, at) =>
			`<a class="ui-menu-item" role="menuitem" href="#${at}">Item ${at + 1}</a>`,
	);
	document.body.innerHTML = `
		<span class="dz-split" style="position: absolute; ${place}">
			<button type="button" popovertarget="menu">More</button>
			<button type="button">Copy</button>
		</span>
		<div id="menu" class="ui-menu dz-menu" popover role="menu" aria-label="Actions">
			${items.join("")}
		</div>`;
	menus();
};

const control = () => page.getByRole("button", { name: "More" });
const menu = () => document.getElementById("menu") as HTMLElement;
/** What a menu lines up with: its control and the button joined to it. */
const joined = () =>
	(document.querySelector(".dz-split") as HTMLElement).getBoundingClientRect();

/** The sides of the screen the open menu is past, and by how much. */
const past = () => {
	const { left, top, right, bottom } = menu().getBoundingClientRect();
	const { clientWidth, clientHeight } = document.documentElement;
	return Object.entries({
		left: -left,
		top: -top,
		right: right - clientWidth,
		bottom: bottom - clientHeight,
	}).filter(([, by]) => by > 0);
};

afterEach(async () => {
	document.body.replaceChildren();
	document.body.removeAttribute("style");
	await page.viewport(414, 896);
});

// Kills a menu past an edge of the screen, one that leaves its control's right
// edge where it fits there, and one over its control where there is room beside it.
test.each([320, 390, 768, 1280])(
	"at %i px a menu is wholly on the screen, beside its control",
	async (width) => {
		await page.viewport(width, 844);
		for (const across of ["left: 12px", "left: 45%", "right: 12px"]) {
			for (const down of ["top: 12px", "bottom: 12px"]) {
				const place = `${across}; ${down}`;
				mount(place);
				await control().click();
				await expect
					.poll(() => menu().contains(document.activeElement))
					.toBe(true);
				expect(past(), place).toEqual([]);
				const box = menu().getBoundingClientRect();
				const at = joined();
				expect(box.top >= at.bottom || box.bottom <= at.top, place).toBe(true);
				if (across === "right: 12px") {
					expect(box.right, place).toBeCloseTo(at.right);
				}
			}
		}
	},
);

// Kills a key that does not move the focus, one that stops at an end, and one
// that scrolls the page too.
test("the arrow keys, Home, and End move through the items and wrap", async () => {
	await page.viewport(768, 844);
	mount("top: 12px; right: 12px", 3);
	document.body.style.height = "4000px";
	await control().click();
	const focused = () => document.activeElement?.textContent;
	await expect.poll(focused).toBe("Item 1");
	for (const [key, item] of [
		["ArrowDown", "Item 2"],
		["End", "Item 3"],
		["ArrowDown", "Item 1"],
		["ArrowUp", "Item 3"],
		["ArrowUp", "Item 2"],
		["Home", "Item 1"],
	] as const) {
		await userEvent.keyboard(`{${key}}`);
		expect(focused(), key).toBe(item);
	}
	expect(scrollY).toBe(0);
});

// Kills a menu placed only as it opens.
test("a menu open while the window gets narrower stays on the screen, at its control", async () => {
	await page.viewport(768, 844);
	mount("top: 12px; right: 12px");
	await control().click();
	await expect.poll(past).toEqual([]);
	await page.viewport(390, 844);
	await expect.poll(past).toEqual([]);
	expect(menu().getBoundingClientRect().right).toBeCloseTo(joined().right);
});

// Kills a menu that goes where its control is, off the screen on either side.
test.each([0, 2_000])(
	"a menu whose control is scrolled away stays on the screen, scrolled to %i px",
	async (scrolled) => {
		await page.viewport(768, 844);
		mount("top: 1000px; right: 12px");
		document.body.style.height = "4000px";
		const go = (top: number) => scrollTo({ top, behavior: "instant" });
		go(600);
		await control().click();
		await expect.poll(past).toEqual([]);
		go(scrolled);
		await page.viewport(390, 844);
		await expect
			.poll(() => menu().getBoundingClientRect().right)
			.toBeLessThanOrEqual(390);
		expect(past()).toEqual([]);
	},
);

// Kills a menu longer than a phone on its side, whose last items no scroll reaches.
test("a menu that is longer than the screen scrolls to its last item", async () => {
	await page.viewport(390, 844);
	mount("top: 12px; right: 12px", 12);
	await control().click();
	await page.viewport(844, 320);
	await expect.poll(past).toEqual([]);
	const last = page.getByRole("menuitem", { name: "Item 12" });
	last.element().scrollIntoView({ block: "nearest" });
	const { top, bottom } = last.element().getBoundingClientRect();
	expect(top).toBeGreaterThanOrEqual(0);
	expect(bottom).toBeLessThanOrEqual(320);
});
