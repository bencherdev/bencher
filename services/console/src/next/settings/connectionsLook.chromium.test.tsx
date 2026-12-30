import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import { afterEach, describe, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { axeInBothThemes } from "../axe/testing";
import { STATES, linkTo } from "./cardStates";
import Connections, { hold } from "./Connections";
import Frame from "./Frame";
import { openCard, rowOf } from "./openCard";

const WIDTHS = [360, 390, 1440];
const LONGEST = `${"a".repeat(39)}/${"b".repeat(100)}`;

afterEach(() => {
	document.body.replaceChildren();
	document.documentElement.removeAttribute(THEME_ATTRIBUTE);
	hold(undefined);
	vi.restoreAllMocks();
});

const box = (element: Element) => element.getBoundingClientRect();

/** Each state, open as a reader has it. */
const open = async (name: string) => {
	hold(undefined);
	const opened = await openCard(STATES[name], {
		part: () => (
			<Frame slug="hashbrown" section="connections">
				<Connections />
			</Frame>
		),
	});
	return opened.dispose;
};

/** Every text that its own box cuts, and what leaves the card, the dialog, or the screen. */
const cut = () => {
	const found: string[] = [];
	if (document.documentElement.scrollWidth > innerWidth) {
		found.push(`the page is ${document.documentElement.scrollWidth} wide`);
	}
	for (const element of document.querySelectorAll<HTMLElement>(
		".setcard *, .ui-dialog *",
	)) {
		const holder = element.closest(".ui-dialog") ?? element.closest(".setcard");
		if (!holder || box(element).width === 0) {
			continue;
		}
		const { left, right } = box(element);
		const isCut =
			getComputedStyle(element).overflow !== "visible" &&
			element.scrollWidth > element.clientWidth;
		if (
			isCut ||
			left < box(holder).left ||
			right > box(holder).right ||
			right > innerWidth
		) {
			found.push(element.outerHTML.slice(0, 120));
		}
	}
	return found;
};

/** The parts of a row that stand over one another. */
const covered = () => {
	const found: string[] = [];
	for (const row of document.querySelectorAll(".fvalue, .ui-list-item")) {
		const parts = [...row.children].filter((part) => box(part).width > 0);
		parts.forEach((part, index) => {
			for (const other of parts.slice(index + 1)) {
				const [a, b] = [box(part), box(other)];
				if (
					a.left < b.right &&
					b.left < a.right &&
					a.top < b.bottom &&
					b.top < a.bottom
				) {
					found.push(`${part.textContent} | ${other.textContent}`);
				}
			}
		});
	}
	return found;
};

describe("the look of Connections", () => {
	for (const width of WIDTHS) {
		// Kills a card that a phone cuts, in any state or theme.
		test(`nothing is cut or covered at ${width}`, async () => {
			await page.viewport(width, 900);
			for (const name of Object.keys(STATES)) {
				const dispose = await open(name);
				await document.fonts.ready;
				for (const theme of ["light", "dark"]) {
					document.documentElement.setAttribute(THEME_ATTRIBUTE, theme);
					expect(cut(), `${name} ${theme}`).toEqual([]);
					expect(covered(), `${name} ${theme}`).toEqual([]);
				}
				dispose();
			}
		});

		// Kills a name that the reader cannot read before they act on it.
		test(`a name of any length is there in full at ${width}`, async () => {
			await page.viewport(width, 900);
			const { dispose } = await openCard({ github: linkTo(LONGEST) });
			await expect.element(page.getByText(LONGEST)).toBeVisible();
			expect(cut()).toEqual([]);
			expect(covered()).toEqual([]);
			dispose();
		});
	}

	// Kills a button away from the row that it changes, or not at its end.
	test("the buttons end their row", async () => {
		for (const width of WIDTHS) {
			await page.viewport(width, 900);
			const dispose = await open("the app was uninstalled");
			const row = rowOf("Status");
			const last = row?.querySelector(".ui-button:last-of-type");
			expect(row && last).toBeTruthy();
			if (row && last) {
				expect(Math.round(box(last).right)).toBe(Math.round(box(row).right));
			}
			dispose();
		}
	});

	// Kills a target that a finger misses.
	test("every action is at least 44 pixels tall on a phone", async () => {
		await page.viewport(390, 900);
		for (const name of Object.keys(STATES)) {
			const dispose = await open(name);
			for (const target of document.querySelectorAll(
				".setcard a, .setcard button, .ui-dialog button",
			)) {
				expect(
					box(target).height,
					`${name}: ${target.textContent}`,
				).toBeGreaterThanOrEqual(44);
			}
			dispose();
		}
	});

	// Kills a name, a role, or a contrast that a reader cannot use.
	for (const name of Object.keys(STATES)) {
		test(`${name} passes axe in both themes`, async () => {
			await axeInBothThemes(() => open(name), [1440, 390, 360]);
		});
	}
});
