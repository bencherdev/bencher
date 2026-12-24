import "@bencherdev/ui/styles.css";
import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { cdp, commands, page, userEvent } from "vitest/browser";
import { axeInBothThemes, PHONE } from "../axe/testing";
import { drawnDuring, near, pixelAt, tokenRgb } from "../plot/pixels";
import type { View } from "./changes";
import { type Flame, fold } from "./flame";
import { LIMITS, type Refusal } from "./limits";
import type { Opened } from "./open";
import { pathOf } from "./path";
import ProfileGraph from "./ProfileGraph";
import { flameOf, nodeAt, profileOf } from "./testing";

let dispose: (() => void) | undefined;

const close = () => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
};

beforeEach(async () => {
	await page.viewport(1280, 900);
	document.documentElement.setAttribute(THEME_ATTRIBUTE, "dark");
});

afterEach(async () => {
	close();
	document.documentElement.removeAttribute(THEME_ATTRIBUTE);
	await page.viewport(414, 896);
});

const open = (
	given: Opened | undefined,
	{
		zoom: startZoom,
		view: startView = "time" as View,
		compared = given !== undefined &&
			"flame" in given &&
			given.flame.base !== undefined,
	}: {
		zoom?: string;
		view?: View;
		compared?: boolean;
	} = {},
) => {
	const root = document.createElement("main");
	document.body.append(root);
	const [opened, setOpened] = createSignal(given);
	const [zoom, setZoom] = createSignal(startZoom);
	const [view, setView] = createSignal(startView);
	dispose = render(
		() => (
			<>
				<ProfileGraph
					opened={opened()}
					compared={compared}
					zoom={zoom()}
					onZoomChange={setZoom}
					view={view()}
					onViewChange={setView}
				/>
				<p>What follows</p>
			</>
		),
		root,
	);
	return { zoom, view, setOpened, setZoom, setView };
};

const ONE = flameOf({
	"app!main:3;app!parse:20;app!read:7": 300,
	"app!main:9;app!parse:12": 300,
	"app!main;app!draw": 300,
	"app!main;app!idle": 100,
});
const TWO = flameOf(
	{ "main;slow": 600, "main;same": 300, "main;added": 100 },
	{ "main;slow": 300, "main;same": 300, "main;removed": 400 },
);

const graph = () => page.getByRole("application", { name: "Flame graph" });
const status = () => page.getByRole("status");
const canvas = () =>
	graph().element().querySelector("canvas") as HTMLCanvasElement;
const press = (keys: string) => userEvent.keyboard(keys);
const focus = () =>
	(graph().element() as HTMLElement).focus({ preventScroll: true });
const topOf = (element: Element) => element.getBoundingClientRect().top;
/** The outlines of the chosen frame and of the one under the mouse. */
const outlines = () => [...graph().element().querySelectorAll("canvas ~ *")];
const said = (text: string) =>
	expect.element(page.getByText(text, { exact: true })).toBeInTheDocument();

/** The middle of a node's box, in client coordinates, by its share of the graph's width. */
const pointAt = (depth: number, across: number, rowHeight = 22) => {
	const box = canvas().getBoundingClientRect();
	return {
		x: box.left + box.width * across,
		y: box.top + (depth + 0.5) * rowHeight,
	};
};
const clickAt = async (depth: number, across: number) => {
	const box = canvas().getBoundingClientRect();
	await userEvent.click(canvas(), {
		position: { x: box.width * across, y: (depth + 0.5) * 22 },
	});
};
const tapAt = async (depth: number, across: number) => {
	await commands.touch("touchStart", [
		{ id: 1, ...pointAt(depth, across, 28) },
	]);
	await commands.touch("touchEnd", []);
};

describe("the status line", () => {
	test("reads the whole profile until a frame is chosen", async () => {
		open({ flame: ONE });
		await expect.element(status()).toHaveTextContent("All CPU time");
		await expect.element(status()).toHaveTextContent("1.00 s 100.0%");
	});

	test("reads the frame under the mouse, and stops when it leaves", async () => {
		open({ flame: ONE });
		await userEvent.hover(canvas(), {
			position: { x: canvas().clientWidth * 0.3, y: 2.5 * 22 },
		});
		await expect
			.element(status())
			.toHaveTextContent("parsesrc/main.rs:12-20 in app601.81 ms 60.0%");
		await userEvent.hover(page.getByRole("searchbox"));
		await expect.element(status()).toHaveTextContent("All CPU time");
	});

	test("says a change and its sign in words", async () => {
		open({ flame: TWO });
		await userEvent.hover(canvas(), {
			position: { x: canvas().clientWidth * 0.2, y: 2.5 * 22 },
		});
		await expect
			.element(status())
			.toHaveTextContent("300.90 ms more (+100.0%)");
	});

	test("is heard again for the next frame that reads the same", async () => {
		open({ flame: flameOf({ "walk;walk": 9 }) });
		focus();
		await press("{ArrowDown}");
		await expect.element(status()).toHaveTextContent("walk");
		const before = status().element().textContent;
		let heard = 0;
		// Only what is new on the page is sure to be read.
		const listener = new MutationObserver(() => heard++);
		listener.observe(status().element(), { childList: true, subtree: true });
		await press("{ArrowDown}");
		await expect.poll(() => heard).toBe(1);
		listener.disconnect();
		expect(status().element().textContent).toBe(before);
	});

	// Written as an element, this name would be an image that fails to load.
	test("writes a name as text, whatever is in it", async () => {
		const name = "<img src=x onerror=document.title='run'>\u202eabc";
		open({ flame: flameOf({ [name]: 9 }) });
		await clickAt(1, 0.5);
		await expect
			.element(status())
			.toHaveTextContent(
				"<img src=x onerror=document.title='run'>\\u{202e}abc",
			);
		expect(document.querySelector("figure img")).toBeNull();
	});

	// A Hebrew name would else take the numbers after it to its left.
	test("keeps a name's direction to its own line", async () => {
		open({ flame: flameOf({ שלום: 9 }) });
		await clickAt(1, 0.5);
		const name = status().getByText("שלום").element();
		const time = page.getByText("9.03 ms").element();
		expect(name.getBoundingClientRect().bottom).toBeLessThanOrEqual(
			time.getBoundingClientRect().top,
		);
		expect(name.getBoundingClientRect().left).toBeCloseTo(
			time.getBoundingClientRect().left,
			0,
		);
	});
});

describe("the keyboard", () => {
	test("reaches the graph as one stop, and reads each frame it moves to", async () => {
		open({ flame: ONE });
		await userEvent.click(page.getByRole("searchbox"));
		await press("{Tab}");
		await expect.element(graph()).toHaveFocus();
		await press("{Tab}");
		expect(graph().element().contains(document.activeElement)).toBe(false);
		await press("{Shift>}{Tab}{/Shift}");

		await press("{ArrowDown}");
		await expect.element(status()).toHaveTextContent("main");
		await press("{ArrowDown}");
		await expect.element(status()).toHaveTextContent("parse");
		await press("{ArrowRight}");
		await expect.element(status()).toHaveTextContent("draw");
		await press("{ArrowLeft}");
		await expect.element(status()).toHaveTextContent("parse");
		await press("{ArrowUp}");
		await expect.element(status()).toHaveTextContent("main");
	});

	test("zooms in with Enter, and out the way it came with Escape", async () => {
		const { zoom } = open({ flame: ONE });
		focus();
		await press("{ArrowDown}{ArrowDown}{Enter}");
		const parse = pathOf(ONE, nodeAt(ONE, "main;parse"));
		expect(zoom()).toBe(parse);
		await press("{ArrowDown}{Enter}");
		expect(zoom()).toBe(pathOf(ONE, nodeAt(ONE, "main;parse;read")));
		await press("{Escape}");
		expect(zoom()).toBe(parse);
		await press("{Escape}");
		expect(zoom()).toBeUndefined();
	});

	// An arrow would scroll the page too, and Escape with no zoom may close what holds the graph.
	test("keeps from the page only the keys it uses", async () => {
		open({ flame: ONE });
		focus();
		const kept: Record<string, boolean> = {};
		const listen = (event: KeyboardEvent) => {
			kept[event.key] = event.defaultPrevented;
		};
		document.addEventListener("keydown", listen);
		await press("{ArrowDown}{Escape}a");
		document.removeEventListener("keydown", listen);
		expect(kept).toEqual({ ArrowDown: true, Escape: false, a: false });
	});

	test("keeps the frame it moves to in view, and never scrolls the page", async () => {
		const deep = Array.from({ length: 60 }, (_, level) => `f${level}`);
		open({ flame: flameOf({ [deep.join(";")]: 1 }) });
		const area = graph().element() as HTMLElement;
		area.focus({ preventScroll: true });
		await press("{ArrowDown>60/}");
		await expect.element(status()).toHaveTextContent("f59");
		expect(area.scrollTop).toBe(61 * 22 - area.clientHeight);
		await press("{ArrowUp>60/}");
		expect(area.scrollTop).toBe(0);
		expect(document.scrollingElement?.scrollTop).toBe(0);
	});
});

describe("in a deep stack", () => {
	const deep = Array.from({ length: 120 }, (_, level) => `f${level}`);
	const DEEP = flameOf({ [deep.join(";")]: 1 });
	const pane = () => graph().element().getBoundingClientRect();
	const expectInPane = () => {
		const [box] = outlines().map((each) => each.getBoundingClientRect());
		expect(box?.top).toBeGreaterThanOrEqual(pane().top);
		expect(box?.bottom).toBeLessThanOrEqual(pane().bottom);
	};

	test.each([
		[1280, 22],
		[PHONE, 28],
	])(
		"shows part of the row below the last whole one, at %s pixels",
		async (width, row) => {
			await page.viewport(width, 844);
			open({ flame: DEEP });
			expect(pane().height % row).toBeCloseTo(row / 2, 0);
			focus();
			await press("{ArrowDown>60/}");
			const [box] = outlines().map((each) => each.getBoundingClientRect());
			// The gap under a frame is a pixel of its row.
			expect(pane().bottom - (box?.bottom ?? 0)).toBeCloseTo(row / 2 + 1, 0);
		},
	);

	test("reads the frame that a scroll brings under the mouse", async () => {
		open({ flame: DEEP });
		graph().element().scrollTop = 50 * 22;
		await expect
			.poll(() => canvas().getBoundingClientRect().top)
			.toBe(pane().top);
		await userEvent.hover(canvas(), { position: { x: 600, y: 3.5 * 22 } });
		// The root is the first row, and `f0` the next.
		await expect.element(status()).toHaveTextContent("f52");
	});

	test("keeps the chosen frame in view when the zoom goes back out", async () => {
		open({ flame: DEEP });
		focus();
		await press("{ArrowDown>60/}{Enter}");
		expectInPane();
		await press("{Escape}");
		await expect.element(status()).toHaveTextContent("f59");
		expectInPane();
		await press("{Enter}");
		await page.getByRole("button", { name: "Zoom out" }).click();
		expectInPane();
	});
});

describe("a zoom", () => {
	test("is one click with a mouse, and the frame fills the width", async () => {
		const { zoom } = open({ flame: ONE });
		await clickAt(2, 0.7);
		expect(zoom()).toBe(pathOf(ONE, nodeAt(ONE, "main;draw")));
		// Now `draw` is under every point of its row.
		await clickAt(2, 0.05);
		await expect.element(status()).toHaveTextContent("draw");
		await page.getByRole("button", { name: "Zoom out" }).click();
		expect(zoom()).toBeUndefined();
		await expect.element(graph()).toHaveFocus();
	});

	test("is said, as going back out is", async () => {
		open({ flame: ONE });
		focus();
		await press("{ArrowDown}{ArrowDown}{Enter}");
		await said("Zoomed to parse, level 2");
		await press("{Escape}");
		await said("Whole profile");
	});

	test("is said each time, from one frame to another of its name too", async () => {
		const flame = flameOf({ "visit;walk;visit": 9, "main;visit": 5 });
		const { setZoom } = open({ flame });
		const region = graph().element().previousElementSibling as Element;
		const heard: (string | null)[] = [];
		const listener = new MutationObserver(() => heard.push(region.textContent));
		listener.observe(region, {
			childList: true,
			characterData: true,
			subtree: true,
		});
		focus();
		await press("{ArrowDown}{Enter}{ArrowDown}{ArrowDown}{Enter}{Escape}");
		await press("{Escape}");
		// As the browser's Back does.
		setZoom(pathOf(flame, nodeAt(flame, "main;visit")));
		await expect.poll(() => heard.length).toBe(5);
		listener.disconnect();
		expect(heard).toEqual([
			"Zoomed to visit, level 1",
			"Zoomed to visit, level 3",
			"Zoomed to visit, level 1",
			"Whole profile",
			"Zoomed to visit, level 2",
		]);
	});

	// Only its owner can move it from one frame to such another.
	test("is said again for a frame of its name on its level", async () => {
		const flame = flameOf({ "a;visit": 9, "b;visit": 5 });
		const { setZoom } = open({ flame });
		const region = graph().element().previousElementSibling as Element;
		let heard = 0;
		// Only what is new on the page is sure to be read.
		const listener = new MutationObserver(() => heard++);
		listener.observe(region, { childList: true });
		setZoom(pathOf(flame, nodeAt(flame, "a;visit")));
		await expect.poll(() => heard).toBe(1);
		setZoom(pathOf(flame, nodeAt(flame, "b;visit")));
		await expect.poll(() => heard).toBe(2);
		listener.disconnect();
	});

	test("starts at the frame its owner names, and follows it", async () => {
		const path = pathOf(ONE, nodeAt(ONE, "main;parse"));
		const { setZoom } = open({ flame: ONE }, { zoom: path });
		await expect.element(status()).toHaveTextContent("parse");
		setZoom(undefined);
		await expect.element(status()).toHaveTextContent("All CPU time");
	});

	test("to a caller is a zoom out, and does not lead back in", async () => {
		const { zoom } = open(
			{ flame: ONE },
			{ zoom: pathOf(ONE, nodeAt(ONE, "main;parse")) },
		);
		await clickAt(1, 0.5);
		expect(zoom()).toBe(pathOf(ONE, nodeAt(ONE, "main")));
		focus();
		await press("{Escape}");
		expect(zoom()).toBeUndefined();
	});

	// As the browser's Back does.
	test("moved by its owner forgets the way the reader came", async () => {
		const { zoom, setZoom } = open({ flame: ONE });
		await clickAt(2, 0.3);
		setZoom(pathOf(ONE, nodeAt(ONE, "main;draw")));
		await expect.element(status()).toHaveTextContent("draw");
		focus();
		await press("{Escape}");
		expect(zoom()).toBeUndefined();
	});

	test.each([
		["Zoom", "{ArrowDown}{ArrowDown}", "main"],
		["Zoom out", "{ArrowDown}{Enter}", ""],
	])(
		"moved by its owner keeps the focus in the graph when it disables %s",
		async (name, keys, to) => {
			const { setZoom } = open({ flame: ONE });
			focus();
			await press(keys);
			const button = page.getByRole("button", { name, exact: true });
			(button.element() as HTMLElement).focus();
			setZoom(to === "" ? undefined : pathOf(ONE, nodeAt(ONE, to)));
			await expect.element(button).toBeDisabled();
			await expect.element(graph()).toHaveFocus();
		},
	);

	// Kills a graph that takes the focus from a button that saves elsewhere on
	// the page, as its files arrive or as its owner moves the zoom.
	test("leaves the focus on a disabled button that is not its own", async () => {
		const other = document.createElement("button");
		document.body.append(other);
		const hold = () => {
			other.disabled = false;
			other.focus();
			other.disabled = true;
		};
		hold();
		const { setZoom } = open({ flame: ONE });
		await expect.element(graph()).toBeInTheDocument();
		expect(document.activeElement).not.toBe(graph().element());
		hold();
		setZoom(pathOf(ONE, nodeAt(ONE, "main")));
		await expect
			.element(page.getByRole("button", { name: "Zoom out" }))
			.toBeEnabled();
		expect(document.activeElement).not.toBe(graph().element());
		other.remove();
	});

	test("moved by its owner leaves the focus where it does not disable it", async () => {
		const { setZoom } = open({ flame: ONE });
		const box = page.getByRole("searchbox");
		await userEvent.click(box);
		setZoom(pathOf(ONE, nodeAt(ONE, "main")));
		await expect
			.element(page.getByRole("button", { name: "Zoom out" }))
			.toBeEnabled();
		await expect.element(box).toHaveFocus();
	});

	test("to a frame the profile does not have is the whole profile", async () => {
		open({ flame: ONE }, { zoom: "gone" });
		await expect.element(status()).toHaveTextContent("All CPU time");
	});
});

describe("a finger", () => {
	beforeEach(() => page.viewport(PHONE, 844));

	test("reads a frame, and zooms with a button it can press", async () => {
		const { zoom } = open({ flame: ONE });
		await tapAt(2, 0.7);
		await expect.element(status()).toHaveTextContent("draw");
		expect(zoom()).toBeUndefined();
		const button = page.getByRole("button", { name: "Zoom", exact: true });
		const box = button.element().getBoundingClientRect();
		expect(box.height).toBeGreaterThanOrEqual(44);
		expect(box.width).toBeGreaterThanOrEqual(44);
		await button.click();
		expect(zoom()).toBe(pathOf(ONE, nodeAt(ONE, "main;draw")));
	});

	test.each([320, PHONE, 480])(
		"never finds a page that scrolls sideways, or a graph that moves, at %s pixels",
		async (width) => {
			await page.viewport(width, 844);
			const long = `core::${"very_long_module::".repeat(20)}function`;
			// `b` is in no file and no binary the profile names.
			const profile = (x: number) => {
				const given = profileOf({ [`${long};x`]: x, "main;b": 700 });
				return {
					...given,
					binaries: given.binaries.map((binary, row) =>
						given.functions[row]?.name === "b" ? "" : binary,
					),
					functions: given.functions.map(({ name, file }) => ({
						name,
						file: name === "b" ? "" : file,
					})),
				};
			};
			open({ flame: fold(profile(900), profile(100), LIMITS) });
			const before = topOf(graph().element());
			const expectStill = () => {
				expect(document.documentElement.scrollWidth).toBe(width);
				expect(topOf(graph().element())).toBe(before);
			};
			for (const [depth, across] of [
				[1, 0.1],
				[2, 0.1],
				[2, 0.9],
				[0, 0.5],
			] as const) {
				await tapAt(depth, across);
				expectStill();
			}
			await tapAt(1, 0.9);
			await wholeName().click();
			expectStill();
			await userEvent.type(page.getByRole("searchbox"), "x");
			expectStill();
		},
	);

	test("finds the graph in the first quarter of its screen", () => {
		open({ flame: TWO });
		const figure = document.querySelector("figure") as Element;
		expect(topOf(graph().element()) - topOf(figure)).toBeLessThan(844 / 4);
	});
});

const LONG =
	"<core::iter::Map<alloc::vec::IntoIter<report::Row>, F> as Iterator>";
const wholeName = () => status().getByRole("button");

describe("a name too long for its line", () => {
	const CUT = flameOf({
		[`${LONG.repeat(4)}::fold`]: 9,
		[`${LONG.repeat(4)}::next`]: 5,
	});

	test("keeps the end, which names the function", async () => {
		open({ flame: CUT });
		await userEvent.hover(canvas(), {
			position: { x: canvas().clientWidth * 0.1, y: 1.5 * 22 },
		});
		await expect
			.poll(() =>
				status()
					.element()
					.querySelector("[data-cut]")
					?.getAttribute("data-tail"),
			)
			.toBe("fold");
	});

	test.each([
		["dots", `com.${"example.".repeat(20)}Reader.readAll`, "readAll"],
		[
			"a hash",
			`core::${"ptr::".repeat(20)}drop_in_place::h0123456789abcdef`,
			"drop_in_place",
		],
	])("keeps the function's name in one with %s", async (_, name, tail) => {
		open({ flame: flameOf({ [name]: 9 }) });
		focus();
		await press("{ArrowDown}");
		await expect
			.poll(() => wholeName().element().getAttribute("data-tail"))
			.toBe(tail);
	});

	test("opens over the graph, and closes for another frame", async () => {
		open({ flame: CUT });
		const before = topOf(graph().element());
		focus();
		await press("{ArrowDown}");
		await wholeName().click();
		const name = wholeName().element();
		expect(name.getAttribute("aria-expanded")).toBe("true");
		expect(name.scrollWidth).toBeLessThanOrEqual(1280);
		expect(topOf(graph().element())).toBe(before);
		await userEvent.hover(canvas(), {
			position: { x: canvas().clientWidth * 0.9, y: 1.5 * 22 },
		});
		await expect.element(status()).toHaveTextContent("::next");
		expect(topOf(graph().element())).toBe(before);
		await userEvent.hover(page.getByRole("searchbox"));
		await expect.element(status()).toHaveTextContent("::fold");
		expect(isOpen()).toBe("false");
	});

	const isOpen = () => wholeName().element().getAttribute("aria-expanded");
	const hoverAt = (across: number) =>
		userEvent.hover(canvas(), {
			position: { x: canvas().clientWidth * across, y: 1.5 * 22 },
		});
	const HERE = { position: { x: 100, y: 1.5 * 22 } };
	const zoomButton = () =>
		page.getByRole("button", { name: "Zoom", exact: true });
	const expectFocusSeen = () => {
		const at = document.activeElement as Element;
		const { left, top, width } = at.getBoundingClientRect();
		const seen = document.elementFromPoint(left + width / 2, top + 4);
		expect(at.contains(seen)).toBe(true);
	};
	const openName = async (flame: Flame) => {
		const opened = open({ flame });
		focus();
		await press("{ArrowDown}");
		const firstLine = () => {
			const range = document.createRange();
			range.selectNodeContents(wholeName().element());
			return range.getClientRects()[0]?.top ?? Number.NaN;
		};
		await expect.element(wholeName()).toBeInTheDocument();
		const before = firstLine();
		await wholeName().click();
		expect(isOpen()).toBe("true");
		// It opens where it was, but for a border and its line's own height.
		expect(Math.abs(firstLine() - before)).toBeLessThan(5);
		expect(lookAt().faults).toEqual([]);
		return opened;
	};
	const CUT_NAME = `${LONG.repeat(4)}::fold`;
	const TWO_FRAMES = flameOf({ [CUT_NAME]: 9, short: 5 });
	/** As a window that loses the focus sends it, its own focus where it was. */
	const leaveWindow = () => {
		const name = wholeName().element();
		name.dispatchEvent(new FocusEvent("blur"));
		name.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
	};

	test("stays over what is below it when the view changes", async () => {
		const { setView } = await openName(
			flameOf({ [CUT_NAME]: 900 }, { [CUT_NAME]: 300 }),
		);
		setView("share");
		await expect.element(status()).toHaveTextContent("no clear change");
		expect(isOpen()).toBe("true");
		expect(lookAt().faults).toEqual([]);
	});

	test("stays over what is below it while the mouse crosses its frame", async () => {
		await openName(CUT);
		await userEvent.hover(canvas(), {
			position: { x: canvas().clientWidth * 0.1, y: 1.5 * 22 },
		});
		expect(isOpen()).toBe("true");
		expect(lookAt().faults).toEqual([]);
		await userEvent.hover(page.getByRole("searchbox"));
		expect(isOpen()).toBe("true");
		expect(lookAt().faults).toEqual([]);
	});

	test("closes for the next frame of its name", async () => {
		await openName(flameOf({ [`${CUT_NAME};${CUT_NAME}`]: 9 }));
		focus();
		await press("{ArrowDown}");
		await expect.poll(isOpen).toBe("false");
		expect(lookAt().faults).toEqual([]);
	});

	test("closes with a second press, and covers nothing then", async () => {
		await openName(CUT);
		await wholeName().click();
		expect(isOpen()).toBe("false");
		expect(lookAt().faults).toEqual([]);
	});

	test("closes with Escape, and keeps the focus", async () => {
		await openName(CUT);
		// Which takes the button away from a name that nobody holds.
		await userEvent.hover(canvas(), {
			position: { x: canvas().clientWidth * 0.1, y: 1.5 * 22 },
		});
		const kept: boolean[] = [];
		const listen = (event: KeyboardEvent) => kept.push(event.defaultPrevented);
		document.addEventListener("keydown", listen);
		await press("{Escape}");
		expect(isOpen()).toBe("false");
		await expect.element(wholeName()).toHaveFocus();
		expect(lookAt().faults).toEqual([]);
		await press("{Escape}");
		document.removeEventListener("keydown", listen);
		expect(kept).toEqual([true, false]);
	});

	test.each([1280, PHONE])(
		"closes when the focus leaves it, for a button that is seen, at %s pixels",
		async (width) => {
			await page.viewport(width, 844);
			await openName(CUT);
			await press("{Shift>}{Tab}{/Shift}");
			await expect.element(zoomButton()).toHaveFocus();
			expectFocusSeen();
			expect(isOpen()).toBe("false");
		},
	);

	test.each<[string, () => Promise<void>]>([
		["the focus leaves it", () => press("{Shift>}{Tab}{/Shift}")],
		["a press takes the focus", () => userEvent.click(canvas(), HERE)],
	])("closes when %s while the mouse is on its frame", async (_, leave) => {
		await openName(CUT);
		await userEvent.hover(canvas(), HERE);
		await leave();
		// Else the mouse would bring a button to every frame it passes.
		await hoverAt(0.12);
		expect(wholeName().elements()).toEqual([]);
		expectFocusSeen();
		expect(lookAt().faults).toEqual([]);
	});

	test("stays open for any key but Escape", async () => {
		await openName(CUT);
		await press("{Shift}a{ArrowDown}{Home}");
		expect(isOpen()).toBe("true");
		expect(lookAt().faults).toEqual([]);
	});

	// Safari does not focus a button that a mouse presses.
	test("takes the focus when it opens, so that it can leave", async () => {
		open({ flame: CUT });
		focus();
		await press("{ArrowDown}");
		await expect.element(wholeName()).toBeInTheDocument();
		(wholeName().element() as HTMLElement).click();
		await expect.element(wholeName()).toHaveFocus();
		expect(isOpen()).toBe("true");
	});

	describe("where a press on a button takes the focus from it, as in Safari", () => {
		const take = (event: MouseEvent) => {
			const pressed = event.target as Element;
			if (!event.defaultPrevented && pressed.closest("button")) {
				event.preventDefault();
				(document.activeElement as HTMLElement | null)?.blur();
			}
		};
		beforeEach(() => document.addEventListener("mousedown", take));
		afterEach(() => document.removeEventListener("mousedown", take));

		test("closes with a second press, and opens with a third", async () => {
			await openName(CUT);
			// On its first line, which is under the mouse open and closed.
			const pressName = () =>
				userEvent.click(wholeName(), { position: { x: 20, y: 6 } });
			await pressName();
			expect(isOpen()).toBe("false");
			expect(lookAt().faults).toEqual([]);
			await pressName();
			expect(isOpen()).toBe("true");
			expect(lookAt().faults).toEqual([]);
		});
	});

	describe("keeps the focus, and closes,", () => {
		const expectHeld = async (text: string) => {
			await expect.element(status()).toHaveTextContent(text);
			await expect.element(wholeName()).toHaveFocus();
			expect(isOpen()).toBe("false");
			expect(lookAt().faults).toEqual([]);
		};

		test.each([
			["another long name", CUT, "::next"],
			["a name that fits", TWO_FRAMES, "short"],
		])("while the mouse passes over %s", async (_, flame, text) => {
			await openName(flame);
			await hoverAt(0.9);
			await expectHeld(text);
			await userEvent.hover(page.getByRole("searchbox"));
			await expectHeld("::fold");
			await press("{Enter}");
			expect(isOpen()).toBe("true");
			await press("{Shift>}{Tab}{/Shift}");
			await expect.element(zoomButton()).toHaveFocus();
			expectFocusSeen();
		});

		// As the browser's Back does.
		test("when the owner moves the zoom", async () => {
			const { setZoom } = await openName(TWO_FRAMES);
			setZoom(pathOf(TWO_FRAMES, nodeAt(TWO_FRAMES, "short")));
			await expectHeld("short");
		});
	});

	test("stays open while the reader is in another window", async () => {
		await openName(CUT);
		leaveWindow();
		expect(isOpen()).toBe("true");
		expect(lookAt().faults).toEqual([]);
	});

	test("keeps the focus for a reader who comes back from another window", async () => {
		await openName(TWO_FRAMES);
		await hoverAt(0.9);
		await expect.element(status()).toHaveTextContent("short");
		leaveWindow();
		await expect.element(wholeName()).toHaveFocus();
	});
});

interface Box {
	what: string;
	left: number;
	top: number;
	right: number;
	bottom: number;
	/** On a ground of its own, over what is below it. */
	floats: boolean;
}

/** What a reader sees around the graph: every text, and what is wrong with where it is. */
const lookAt = () => {
	const figure = document.querySelector("figure") as Element;
	const faults: string[] = [];
	const texts: Box[] = [];
	const covers = new Set<Element>();
	const range = document.createRange();
	const walker = document.createTreeWalker(figure, NodeFilter.SHOW_TEXT);
	for (let node = walker.nextNode(); node; node = walker.nextNode()) {
		const what = node.textContent?.trim() ?? "";
		range.selectNodeContents(node);
		const { left, top, right, bottom } = range.getBoundingClientRect();
		const box = { what, left, top, right, bottom, floats: false };
		let [cut, dots, scrolls] = [false, false, false];
		for (
			let at = node.parentElement;
			at && at !== figure;
			at = at.parentElement
		) {
			const style = getComputedStyle(at);
			const clip = at.getBoundingClientRect();
			if (style.overflowX !== "visible") {
				const wide = box.right > clip.right + 0.5 || box.left < clip.left - 0.5;
				dots ||= wide && style.textOverflow === "ellipsis";
				cut ||= wide || (box.bottom > clip.bottom + 1 && !scrolls);
				scrolls ||= style.overflowY === "auto";
				box.left = Math.max(box.left, clip.left);
				box.top = Math.max(box.top, clip.top);
				box.right = Math.min(box.right, clip.right);
				box.bottom = Math.min(box.bottom, clip.bottom);
			}
			if (
				style.position === "absolute" &&
				!["transparent", "rgba(0, 0, 0, 0)"].includes(style.backgroundColor)
			) {
				box.floats = true;
				covers.add(at);
			}
		}
		// What a screen reader alone reads is a pixel wide.
		if (what === "" || box.right - box.left <= 1 || box.bottom <= box.top) {
			continue;
		}
		texts.push(box);
		const named = node.parentElement?.closest(".ui-trunc");
		if (cut && !(dots && named)) {
			faults.push(`${what} is cut`);
		}
	}
	const solid = [
		...figure.querySelectorAll(
			"button:not(.ui-trunc), input[type=search], [role=radiogroup], [role=application]",
		),
	].map((element) => {
		const { left, top, right, bottom } = element.getBoundingClientRect();
		const what = element.getAttribute("aria-label") ?? element.textContent;
		return { what, left, top, right, bottom, element };
	});
	type Edges = Pick<Box, "left" | "top" | "right" | "bottom">;
	const meet = (one: Edges, two: Edges) =>
		Math.min(one.right, two.right) - Math.max(one.left, two.left) > 1 &&
		Math.min(one.bottom, two.bottom) - Math.max(one.top, two.top) > 1;
	const flat = texts.filter(({ floats }) => !floats);
	flat.forEach((text, index) => {
		for (const other of flat.slice(index + 1)) {
			if (meet(text, other)) {
				faults.push(`${text.what} is over ${other.what}`);
			}
		}
		for (const { element, ...box } of solid) {
			if (!element.textContent?.includes(text.what) && meet(text, box)) {
				faults.push(`${text.what} is over ${box.what}`);
			}
		}
	});
	for (const cover of covers) {
		const over = cover.getBoundingClientRect();
		const open = cover.querySelector("[data-open]") !== null;
		for (const text of flat) {
			if (meet(text, over) && !(open && text.bottom <= over.bottom + 1)) {
				faults.push(
					`${text.what} is ${open ? "half under the open" : "under a closed"} name`,
				);
			}
		}
	}
	return { faults, texts: texts.map(({ what }) => what) };
};

describe("every row has room for its text", () => {
	// Near the longest time a profile may hold, which takes the most letters.
	const long = `${LONG.repeat(4)}::fold`;
	const small = Object.fromEntries(
		Array.from({ length: 100_000 }, (_, row) => [`main;g${row}`, 5]),
	);
	const profile = (samples: number) =>
		profileOf({ ...small, [`main;${long}`]: samples }, { period: 8e9 });
	const [own, base] = [profile(593_280), profile(60_000)];
	const GRAPHS = {
		"a profile": fold(own, undefined, LIMITS),
		"a comparison": fold(own, base, LIMITS),
	};
	const CASES = [320, 360, PHONE, 768, 800, 1024, 1280].flatMap((width) =>
		(["a profile", "a comparison"] as const).map(
			(kind) => [kind, width] as const,
		),
	);

	test.each(CASES)("in %s at %s pixels", async (kind, width) => {
		await page.viewport(width, 844);
		open({ flame: GRAPHS[kind] });
		const compared = kind === "a comparison";
		(document.querySelector("main") as HTMLElement).style.padding = "16px";
		const top = topOf(graph().element());
		const expectRoom = async (...shown: string[]) => {
			for (const text of shown) {
				await expect.poll(() => lookAt().texts).toContain(text);
			}
			expect(lookAt().faults).toEqual([]);
			expect(topOf(graph().element())).toBe(top);
			expect(document.documentElement.scrollWidth).toBe(width);
		};
		const search = page.getByRole("searchbox");
		const legend = compared
			? [
					"More",
					"Less",
					"No clear change",
					...(width > 320 ? ["±", "Mixed"] : []),
				]
			: [];
		await expectRoom("All CPU time", ...legend);

		focus();
		await press("{ArrowDown}{ArrowDown}");
		const facts = compared
			? [
					"4.75e15 ns, was 133.33 h",
					"54.3%, was 10.7%",
					"4.27e15 ns more (+888.8%)",
				]
			: ["4.75e15 ns", "54.3%"];
		await expectRoom(long, ...facts, ...legend);

		await wholeName().click();
		await expectRoom(long);
		if (compared) {
			await page.getByRole("radio", { name: "Share" }).click();
			await expectRoom(long, "43.6 points more");
			await page.getByRole("radio", { name: "Time" }).click();
		} else {
			await wholeName().click();
		}

		await userEvent.type(search, "g");
		await expectRoom(
			compared
				? "100,000 frames, 4.00e15 ns, was 4.00e15 ns"
				: "100,000 frames, 4.00e15 ns, 45.7%",
			...facts,
			// Where there is room for both.
			...(width >= 1024 ? legend : []),
		);
		focus();
		await press("{Enter}");
		await expectRoom("100,000 frames, none in this zoom", ...facts);
	});

	// As beside a page's navigation.
	test("in a column narrower than the screen", async () => {
		open({ flame: GRAPHS["a comparison"] });
		(document.querySelector("main") as HTMLElement).style.width = "600px";
		await userEvent.type(page.getByRole("searchbox"), "g");
		await expect
			.poll(() => lookAt().texts)
			.toContain("100,000 frames, 4.00e15 ns, was 4.00e15 ns");
		expect(lookAt().faults).toEqual([]);
	});

	test.each([320, PHONE, 768])(
		"in why there is no base, at %s pixels",
		async (width) => {
			await page.viewport(width, 844);
			open({ flame: ONE, base: "other-clock" }, { compared: true });
			(document.querySelector("main") as HTMLElement).style.padding = "16px";
			expect(lookAt().texts).toContain(
				"The base measures another kind of time",
			);
			await userEvent.type(page.getByRole("searchbox"), "a");
			await expect
				.poll(() => lookAt().texts)
				.toContain("4 frames, 1.00 s, 100.0%");
			expect(lookAt().faults).toEqual([]);
		},
	);
});

describe("the drawing", () => {
	/** Above the row's label by default, and inside the line of a box that has one. */
	const colorAt = (depth: number, across: number, above = 9) => {
		const { x, y } = pointAt(depth, across);
		return pixelAt(canvas(), x, y - above).rgb;
	};
	const token = (name: string) => tokenRgb(`--color-${name}`);

	test("has one fill for every frame of one profile", () => {
		open({ flame: ONE });
		for (const [depth, across] of [
			[0, 0.5],
			[1, 0.5],
			[2, 0.3],
			[2, 0.7],
			[2, 0.95],
		] as const) {
			expect(colorAt(depth, across)).toEqual(token("same"));
		}
		expect(colorAt(3, 0.9)).toEqual(tokenRgb("--color-background-plot"));
	});

	test("fills more, less, and unchanged apart, and signs each change", async () => {
		const drawn = await drawnDuring(async () => {
			open({ flame: TWO });
		});
		// Of 2,000 samples: slow 900, same 600, removed 400, added 100.
		expect(colorAt(2, 0.2)).toEqual(token("more"));
		expect(colorAt(2, 0.6)).toEqual(token("same"));
		expect(colorAt(2, 0.8)).toEqual(token("less"));
		expect(colorAt(2, 0.97)).toEqual(token("more"));
		const labels = drawn.map(({ text }) => text);
		expect(labels.slice(-7)).toEqual([
			"+",
			"slow",
			"same",
			"-",
			"removed",
			"+",
			"added",
		]);
	});

	/** Every color a part of a row has, that far above its middle. */
	const colorsIn = (
		depth: number,
		from: number,
		to: number,
		above?: number,
	) => {
		const colors = new Set<string>();
		const { width } = canvas().getBoundingClientRect();
		for (let x = Math.ceil(from * width); x < to * width; x++) {
			colors.add(String(colorAt(depth, x / width, above)));
		}
		return colors;
	};
	const ground = () => tokenRgb("--color-background-plot");

	test("shows how the frames that are too narrow for a box changed, together", async () => {
		const small = (count: number) =>
			Object.fromEntries(
				Array.from({ length: 3_000 }, (_, row) => [`main;f${row}`, count]),
			);
		const drawn = await drawnDuring(async () => {
			open({
				flame: flameOf(
					{ ...small(3), "main;same": 4_000 },
					{ ...small(1), "main;same": 4_000 },
				),
			});
		});
		expect(colorAt(2, 0.1)).toEqual(token("same"));
		// A comb, which no frame of its own looks like.
		expect(colorsIn(2, 0.7, 0.9)).toEqual(
			new Set([String(token("more")), String(ground())]),
		);
		expect(drawn.map(({ text }) => text).slice(-3)).toEqual([
			"same",
			"+",
			"3,000 frames",
		]);
	});

	// Half take three times as long and half a third as long, so together they take the same.
	test("marks a gray box of many that holds a frame that changed", async () => {
		const many = (even: number, odd: number) =>
			Object.fromEntries(
				Array.from({ length: 3_000 }, (_, row) => [
					`main;f${row}`,
					row % 2 === 0 ? even : odd,
				]),
			);
		const labels = async (flame: Flame) => {
			const drawn = await drawnDuring(async () => {
				open({ flame });
			});
			expect(colorAt(2, 0.01)).toEqual(token("same"));
			// The ground of its label has the line of a frame's box.
			expect(colorsIn(2, 0, 0.05, 10.5)).toEqual(
				new Set([String(token("same-edge"))]),
			);
			close();
			return drawn.map(({ text }) => text).slice(-2);
		};
		expect(await labels(flameOf(many(120, 40), many(40, 120)))).toEqual([
			"±",
			"3,000 frames",
		]);
		expect(await labels(flameOf(many(120, 40), many(120, 40)))).toEqual([
			"main",
			"3,000 frames",
		]);
	});

	// The browser takes every fill and shadow away, and keeps borders.
	test("has a swatch for each color in the legend where the reader forces their own", async () => {
		const force = (value: string) =>
			cdp().send("Emulation.setEmulatedMedia", {
				features: [{ name: "forced-colors", value }],
			});
		await force("active");
		try {
			open({ flame: TWO });
			expect(matchMedia("(forced-colors: active)").matches).toBe(true);
			const swatches = [...document.querySelectorAll("li > [aria-hidden]")];
			expect(swatches).toHaveLength(4);
			for (const each of swatches) {
				const { borderTopWidth, borderTopStyle, borderTopColor } =
					getComputedStyle(each);
				expect([borderTopWidth, borderTopStyle]).toEqual(["1px", "solid"]);
				expect(borderTopColor).not.toBe(
					getComputedStyle(document.body).backgroundColor,
				);
			}
		} finally {
			await force("none");
		}
	});

	test("names the mark in the legend, in the colors it is drawn in", () => {
		open({ flame: TWO });
		const sign = getComputedStyle(
			page.getByText("±", { exact: true }).element(),
		);
		const rgb = (name: string) => `rgb(${tokenRgb(name).join(", ")})`;
		expect(sign.color).toBe(rgb("--color-text-primary"));
		expect(sign.backgroundColor).toBe(rgb("--color-same"));
		expect(sign.borderTopColor).toBe(rgb("--color-same-edge"));
		const more = page.getByText("+", { exact: true }).element();
		expect(getComputedStyle(more).borderTopColor).toBe("rgba(0, 0, 0, 0)");
	});

	test("keeps the sign of a colored box, whose frames changed too", async () => {
		const many = (count: number) =>
			Object.fromEntries(
				Array.from({ length: 3_000 }, (_, row) => [`main;f${row}`, count]),
			);
		const drawn = await drawnDuring(async () => {
			open({ flame: flameOf(many(120), many(40)) });
		});
		expect(colorAt(2, 0.01)).toEqual(token("more"));
		expect(drawn.map(({ text }) => text).slice(-2)).toEqual([
			"+",
			"3,000 frames",
		]);
	});

	test("marks one too narrow for a sign", () => {
		const few = (even: number, odd: number) => ({
			"main;same": 50_000,
			...Object.fromEntries(
				Array.from({ length: 6 }, (_, row) => [
					`main;f${row}`,
					row % 2 === 0 ? even : odd,
				]),
			),
		});
		/** What is drawn in the middle of the last pixels of the row. */
		const middle = (flame: Flame) => {
			open({ flame });
			const { x, y } = pointAt(2, 1);
			const colors = Array.from({ length: 6 }, (_, back) =>
				String(pixelAt(canvas(), x - back - 0.5, y).rgb),
			);
			close();
			return colors;
		};
		const mark = String(tokenRgb("--color-text-primary"));
		expect(middle(flameOf(few(90, 30), few(30, 90)))).toContain(mark);
		expect(middle(flameOf(few(90, 30), few(90, 30)))).not.toContain(mark);
	});

	/** The outermost pixels of a box in the row of `TWO`'s changes, and those just inside them. */
	const sidesOf = (from: number, to: number) => {
		const { left, top, width } = canvas().getBoundingClientRect();
		const start = Math.round(from * width);
		// Past the box there is a gap.
		const end = Math.round(to * width) - 2;
		const at = (x: number, y: number) =>
			pixelAt(canvas(), left + x + 0.5, top + 2 * 22 + y + 0.5).rgb;
		return {
			line: [
				at(start, 3),
				at(end, 3),
				at(start + 60, 0),
				at(start + 60, 20),
				at(start, 0),
				at(end, 20),
			],
			inside: [
				at(start + 1, 3),
				at(end - 1, 3),
				at(start + 60, 1),
				at(start + 60, 19),
			],
		};
	};

	test("has a line inside the box of a frame with no clear change, and in no other", () => {
		open({ flame: TWO });
		expect(sidesOf(0.45, 0.75)).toEqual({
			line: Array(6).fill(token("same-edge")),
			inside: Array(4).fill(token("same")),
		});
		expect(sidesOf(0, 0.45)).toEqual({
			line: Array(6).fill(token("more")),
			inside: Array(4).fill(token("more")),
		});
	});

	// Two strokes that cross would show in a color that is not opaque.
	test("fades a line evenly, its corners too", async () => {
		open({ flame: TWO });
		await userEvent.type(page.getByRole("searchbox"), "slow");
		await expect.poll(() => colorAt(2, 0.6)).not.toEqual(token("same"));
		const { line } = sidesOf(0.45, 0.75);
		expect(new Set(line.map(String)).size).toBe(1);
		expect(line[0]).not.toEqual(token("same-edge"));
		expect(line[0]).not.toEqual(colorAt(2, 0.6));
	});

	test.each([
		["frames with no room for a line around a fill", 500],
		["frames too narrow for a box", 3_000],
	])("draws %s in the color of the line", (_, frames) => {
		open({
			flame: flameOf(
				Object.fromEntries(
					Array.from({ length: frames }, (_, row) => [`main;f${row}`, 1]),
				),
			),
		});
		expect(colorsIn(2, 0.3, 0.9)).toEqual(
			new Set([String(token("same-edge")), String(ground())]),
		);
	});

	test("has a line around the fill of a box with one pixel of room for it", () => {
		open({
			flame: flameOf(
				Object.fromEntries(
					Array.from({ length: 300 }, (_, row) => [`main;f${row}`, 1]),
				),
			),
		});
		const { width } = canvas().getBoundingClientRect();
		const first = [0, 1, 2, 3].map((x) => colorAt(2, (x + 0.5) / width));
		expect(first).toEqual([
			token("same-edge"),
			token("same"),
			token("same-edge"),
			ground(),
		]);
	});

	describe("at a pixel ratio that is not whole", () => {
		const names = Array.from({ length: 16 }, (_, level) => `f${level}`);
		const stack = names.join(";");
		afterEach(() => {
			vi.unstubAllGlobals();
		});

		/** The runs of one color down a column of device pixels, clear of every label. */
		const runsDown = () => {
			const { width, height } = canvas();
			const { data } = (
				canvas().getContext("2d") as CanvasRenderingContext2D
			).getImageData(Math.floor(width * 0.9), 0, 1, height);
			const runs: [string, number][] = [];
			for (let at = 0; at < data.length; at += 4) {
				const color = String([...data.slice(at, at + 3)]);
				const run = runs.at(-1);
				if (run?.[0] === color) {
					run[1]++;
				} else {
					runs.push([color, 1]);
				}
			}
			return runs;
		};

		test("draws each row's lines on whole device pixels", () => {
			vi.stubGlobal("devicePixelRatio", 1.25);
			open({ flame: flameOf({ [stack]: 9 }) });
			// Rows of 27.5 device pixels are 28 and 27 in turn.
			const row = (inside: number) => [
				[String(token("same-edge")), 1],
				[String(token("same")), inside],
				[String(token("same-edge")), 1],
				[String(ground()), 1],
			];
			expect(runsDown().slice(0, 4 * 16)).toEqual(
				Array.from({ length: 8 }, () => [...row(25), ...row(24)]).flat(),
			);
		});

		/** Every color along a row of device pixels, over its labels. */
		const colorsAlong = (depth: number, ratio: number) => {
			const { data } = (
				canvas().getContext("2d") as CanvasRenderingContext2D
			).getImageData(0, Math.ceil((depth * 22 + 2) * ratio), canvas().width, 1);
			return new Set(
				Array.from({ length: data.length / 4 }, (_, x) =>
					String([...data.slice(4 * x, 4 * x + 3)]),
				),
			);
		};
		const rows = (length: number, count: number) =>
			Object.fromEntries(
				Array.from({ length }, (_, row) => [`main;f${row}`, count]),
			);

		// A line between 2 device pixels is a blend of its color and the next.
		test.each([1.1, 1.25, 1.5])(
			"draws each frame's sides on whole device pixels at %s",
			async (ratio) => {
				vi.stubGlobal("devicePixelRatio", ratio);
				const quiet = [token("same-edge"), token("same"), ground()].map(String);
				open({ flame: flameOf(rows(37, 9)) });
				expect(colorsAlong(2, ratio)).toEqual(new Set(quiet));
				close();
				open({ flame: TWO });
				expect(colorsAlong(2, ratio)).toEqual(
					new Set([...quiet, String(token("more")), String(token("less"))]),
				);
				close();
				// Frames too narrow for a box, and what a search lights among them.
				open({ flame: flameOf(rows(3_000, 1)) });
				expect(colorsAlong(2, ratio)).toEqual(new Set(quiet));
				await userEvent.type(page.getByRole("searchbox"), "f77");
				await expect.element(page.getByText(/^11 frames/)).toBeInTheDocument();
				const searched = colorsAlong(2, ratio);
				expect([...searched].filter((color) => !quiet.includes(color))).toEqual(
					// The line's color, faded.
					[expect.any(String)],
				);
			},
		);

		test.each([1.1, 1.25, 1.5])(
			"outlines a frame on the device pixels it is drawn on at %s",
			async (ratio) => {
				vi.stubGlobal("devicePixelRatio", ratio);
				open({ flame: TWO });
				focus();
				await press("{ArrowDown}{ArrowDown}{ArrowRight}");
				await expect.element(status()).toHaveTextContent("same");
				const [outline] = outlines() as HTMLElement[];
				const { left, top, width, height } = (outline as HTMLElement).style;
				const [x, y, wide, high] = [left, top, width, height].map(
					(length) => Number.parseFloat(length) * ratio,
				) as [number, number, number, number];
				for (const length of [x, y, wide, high]) {
					expect(length).toBeCloseTo(Math.round(length), 3);
				}
				const { data } = (
					canvas().getContext("2d") as CanvasRenderingContext2D
				).getImageData(
					Math.round(x) - 1,
					Math.round(y) + 3,
					Math.round(wide) + 2,
					1,
				);
				const at = (pixel: number) =>
					[...data.slice(4 * pixel, 4 * pixel + 3)] as const;
				const last = Math.round(wide);
				expect([at(0), at(1), at(last), at(last + 1)]).toEqual([
					ground(),
					token("same-edge"),
					token("same-edge"),
					ground(),
				]);
			},
		);

		// A page at its smallest zoom, where the gap is less than half a device pixel.
		test("keeps a gap between rows, however few pixels they have", () => {
			vi.stubGlobal("devicePixelRatio", 0.25);
			open({ flame: flameOf({ [stack]: 90 }, { [stack]: 30 }) });
			const more = String(token("more"));
			const runs = runsDown().slice(0, 2 * 16);
			expect(runs.filter(([color]) => color === more)).toHaveLength(16);
			expect(runs.filter(([color]) => color === String(ground()))).toEqual(
				Array(16).fill([String(ground()), 1]),
			);
		});

		test.each([1.1, 1.25])(
			"reads the row that is drawn under the mouse, on every pixel at %s",
			async (ratio) => {
				vi.stubGlobal("devicePixelRatio", ratio);
				open({ flame: flameOf({ [stack]: 9 }) });
				// Each row ends with its gap.
				let row = 0;
				const drawn = runsDown().flatMap(([color, length]) => {
					const pixels = Array<number>(length).fill(row);
					row += color === String(ground()) ? 1 : 0;
					return pixels;
				});
				const { left, top } = canvas().getBoundingClientRect();
				const read = Array.from({ length: 150 }, (_, pixel) => {
					canvas().dispatchEvent(
						new PointerEvent("pointermove", {
							bubbles: true,
							pointerType: "mouse",
							clientX: left + 600,
							clientY: top + pixel / ratio,
						}),
					);
					const name = status().element().querySelector("bdi")?.textContent;
					return ["All CPU time", ...names].indexOf(name ?? "");
				});
				expect(read).toEqual(drawn.slice(0, 150));
			},
		);
	});

	test("has a gap after every frame, however narrow", () => {
		open({
			flame: flameOf(
				Object.fromEntries(
					Array.from({ length: 400 }, (_, row) => [`main;f${row}`, 1]),
				),
			),
		});
		const { width } = canvas().getBoundingClientRect();
		const row = Array.from({ length: Math.floor(width) }, (_, x) =>
			String(colorAt(2, (x + 0.5) / width)),
		);
		const gaps = row.filter((color) => color === String(ground())).length;
		expect(gaps).toBe(400);
	});

	test("draws the callers of a zoomed frame more quietly than it", async () => {
		const { setZoom } = open({ flame: ONE });
		setZoom(pathOf(ONE, nodeAt(ONE, "main;parse")));
		await expect.poll(() => colorAt(2, 0.5)).toEqual(token("same"));
		expect(colorAt(0, 0.5)).toEqual(colorAt(1, 0.5));
		expect(colorAt(1, 0.5)).not.toEqual(token("same"));
	});

	test("follows the theme", async () => {
		open({ flame: ONE });
		const dark = colorAt(1, 0.5);
		document.documentElement.setAttribute(THEME_ATTRIBUTE, "light");
		await expect.poll(() => colorAt(1, 0.5)).toEqual(token("same"));
		expect(near(colorAt(1, 0.5), dark)).toBe(false);
	});

	test("by share, is the same where only the length differs", async () => {
		const twice = flameOf({ a: 2_000, b: 600 }, { a: 1_000, b: 300 });
		const { view } = open({ flame: twice });
		expect(colorAt(1, 0.3)).toEqual(token("more"));
		await page.getByRole("radio", { name: "Share" }).click();
		expect(view()).toBe("share");
		expect(colorAt(1, 0.3)).toEqual(token("same"));
	});
});

describe("the outline", () => {
	/** The color drawn around a point of the page, away from what the frame itself is filled with. */
	const outlineOver = (depth: number, across: number) => {
		const { x, y } = pointAt(depth, across);
		const outline = [...graph().element().querySelectorAll("canvas ~ *")].find(
			(each) => {
				const box = each.getBoundingClientRect();
				return box.left <= x && x < box.right && box.top <= y && y < box.bottom;
			},
		);
		return outline && getComputedStyle(outline).boxShadow;
	};

	// The focus color is an orange too, which a frame that takes more would hide.
	test("of the chosen frame is not the color of a change", async () => {
		open({ flame: TWO });
		focus();
		await press("{ArrowDown}{ArrowDown}");
		await expect.element(status()).toHaveTextContent("slow");
		expect(outlineOver(2, 0.2)).toContain(
			`rgb(${tokenRgb("--color-text-primary").join(", ")})`,
		);
		expect(outlineOver(2, 0.6)).toBeUndefined();
	});
});

describe("a search", () => {
	test("fades what it passes over, and says the time it found", async () => {
		open({ flame: ONE });
		await userEvent.type(page.getByRole("searchbox"), "DRAW");
		await expect
			.element(page.getByText("1 frame, 300.90 ms, 30.0%"))
			.toBeInTheDocument();
		const at = (across: number) => {
			const { x, y } = pointAt(2, across);
			return pixelAt(canvas(), x, y - 9).rgb;
		};
		expect(at(0.7)).toEqual(tokenRgb("--color-same"));
		expect(at(0.3)).not.toEqual(tokenRgb("--color-same"));
	});

	test("lights only what it finds among frames too narrow for a box", async () => {
		const names = Array.from({ length: 3_000 }, (_, row) => `f${1_000 + row}`);
		open({
			flame: flameOf(Object.fromEntries(names.map((name) => [name, 1]))),
		});
		await userEvent.type(page.getByRole("searchbox"), "f2500");
		await said("1 frame, 1.00 ms, <0.1%");
		const { left, width } = canvas().getBoundingClientRect();
		const full = String(tokenRgb("--color-same-edge"));
		const lit = Array.from({ length: Math.floor(width) }, (_, x) => x).filter(
			(x) =>
				String(pixelAt(canvas(), left + x + 0.5, pointAt(1, 0).y).rgb) === full,
		);
		expect(lit).toHaveLength(2);
		expect((lit[0] ?? 0) / width).toBeCloseTo(0.5, 2);
	});

	test("says when the zoom draws none of what it found, and Enter goes there", async () => {
		const { zoom } = open(
			{ flame: ONE },
			{ zoom: pathOf(ONE, nodeAt(ONE, "main;parse")) },
		);
		await userEvent.type(page.getByRole("searchbox"), "draw");
		await said("1 frame, none in this zoom");
		await press("{Enter}");
		expect(zoom()).toBeUndefined();
		await expect.element(status()).toHaveTextContent("draw");
		await said("1 frame, 300.90 ms, 30.0%");
	});

	test("goes with Enter to a match inside the zoom, while it has one", async () => {
		const flame = flameOf({ "a;hit": 10, "b;hit": 30, "a;other": 40 });
		const start = pathOf(flame, nodeAt(flame, "a"));
		const { zoom } = open({ flame }, { zoom: start });
		await userEvent.type(page.getByRole("searchbox"), "hit");
		await press("{Enter}");
		await expect.element(status()).toHaveTextContent("10.03 ms");
		expect(zoom()).toBe(start);
	});
});

describe("with no graph", () => {
	test.each<[string, number, Opened]>([
		["a profile", 1280, { flame: ONE }],
		["a profile", PHONE, { flame: ONE }],
		["a comparison", 1280, { flame: TWO }],
		["a comparison", PHONE, { flame: TWO }],
		["a profile whose base is refused", 1280, { flame: ONE, base: "damaged" }],
		["a profile whose base is refused", PHONE, { flame: ONE, base: "damaged" }],
	])(
		"moves nothing below it when %s arrives, at %s pixels",
		async (name, width, opened) => {
			await page.viewport(width, 844);
			const { setOpened } = open(undefined, {
				compared: name !== "a profile",
			});
			await expect
				.element(page.getByRole("img", { name: "Loading the profile" }))
				.toBeInTheDocument();
			const after = page.getByText("What follows").element();
			const before = topOf(after);
			setOpened(opened);
			await expect.element(graph()).toBeInTheDocument();
			expect(topOf(after)).toBe(before);
		},
	);

	test("says why where a screen reader already listens", async () => {
		const { setOpened } = open(undefined);
		const live = document.querySelector("figure > [aria-live=polite]");
		expect(live?.textContent).toBe("");
		setOpened({ refusal: "damaged" });
		await expect.poll(() => live?.textContent).toBe("This profile is damaged");
	});

	test.each<[Refusal, string]>([
		["not-pprof", "This profile is not a gzipped pprof file"],
		["damaged", "This profile is damaged"],
		["empty", "This profile has no samples"],
		["no-time", "This profile does not measure time"],
		["other-clock", "This profile measures another kind of time"],
		["too-large", "This profile is too large to draw"],
		["too-deep", "This profile has stacks too deep to draw"],
		["long-name", "This profile has a name too long to draw"],
		["too-slow", "This profile takes too long to draw"],
		["failed", "This profile did not load"],
	])("says why in one line for %s", (refusal, text) => {
		open({ refusal });
		expect(document.querySelector("figure")?.textContent).toBe(text);
	});

	test("says why there is no base over the profile alone", async () => {
		open({ flame: ONE, base: "too-large" }, { compared: true });
		await expect
			.element(page.getByText("The base is too large to draw"))
			.toBeInTheDocument();
		await expect.element(graph()).toBeInTheDocument();
		expect(page.getByRole("radio").elements()).toEqual([]);
	});
});

const chosen = (flame: Flame, path: string) => async () => {
	open({ flame }, { zoom: pathOf(flame, nodeAt(flame, "main")) });
	focus();
	await press(path);
	return close;
};

test.each<[string, () => Promise<() => void>]>([
	["one profile", chosen(ONE, "{ArrowDown}")],
	["a comparison", chosen(TWO, "{ArrowDown}")],
	[
		"a refusal",
		async () => {
			open({ refusal: "damaged" });
			return close;
		},
	],
	[
		"a read",
		async () => {
			open(undefined);
			return close;
		},
	],
])("axe finds nothing in %s", async (_, mount) => {
	await axeInBothThemes(mount);
});
