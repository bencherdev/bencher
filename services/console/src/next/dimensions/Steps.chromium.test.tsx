import { Show, createSignal } from "solid-js";
import { afterEach, expect, test } from "vitest";
import { commands, page, userEvent } from "vitest/browser";
import type { JsonMeasure, Scale } from "../../types/bencher";
import { ApiError } from "../api";
import { axeInBothThemes } from "../axe/testing";
import Frame from "../settings/Frame";
import { type Sent, fakeApi, mount } from "../settings/testing";
import { MeasureCards, ScaleSteps, type ThresholdsState } from "./Cards";

let dispose: (() => void) | undefined;

const close = () => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
};
afterEach(close);

const NANOSECONDS = "nanoseconds (ns)";
const LATENCY = [
	["1,000", "microseconds (µs)"],
	["1,000,000", "milliseconds (ms)"],
	["1,000,000,000", "seconds (s)"],
	["60,000,000,000", "minutes (m)"],
	["3,600,000,000,000", "hours (h)"],
];
const OWN = ["1", NANOSECONDS];
const BITS = "bits / second (b/s)";
const BYTES: Scale = [
	{ factor: 8, units: "bytes / second (B/s)" },
	{ factor: 8_000, units: "kilobytes / second (KB/s)" },
];

const NO_THRESHOLDS = {
	total: () => 0,
	first: () => ({ data: [] }),
	rows: () => [],
	load: () => {},
	loading: () => false,
	retry: () => undefined,
} as unknown as ThresholdsState;

const measureOf = (units: string, scale?: Scale): JsonMeasure => ({
	uuid: "measure-uuid",
	project: "p",
	name: "Latency",
	slug: "latency",
	units,
	...(scale ? { scale } : {}),
	created: "2026-09-12T10:00:00Z",
	modified: "2026-09-12T10:00:00Z",
});

/** The Units card of a measure, in the frame that gives it its width, with what its page was sent. */
const show = async (
	units: string,
	{
		scale,
		edit = true,
		width = 1280,
		answer,
	}: {
		scale?: Scale;
		edit?: boolean;
		width?: number;
		answer?: (sent: Sent) => Promise<unknown>;
	} = {},
) => {
	await page.viewport(width, 900);
	await ScaleSteps.preload();
	const { api, sent } = fakeApi(answer);
	const [measure, setMeasure] = createSignal(measureOf(units, scale));
	const [here, setHere] = createSignal(true);
	const mounted = mount(
		() => (
			<Show when={here()}>
				<Frame slug="hashbrown" section="dimensions">
					<MeasureCards
						slug="hashbrown"
						measure={measure()}
						thresholds={NO_THRESHOLDS}
						edit={edit}
					/>
					<button type="button" onClick={() => setHere(false)}>
						Leave the page
					</button>
				</Frame>
			</Show>
		),
		{ api },
	);
	dispose = mounted.dispose;
	return {
		client: mounted.client,
		sent,
		setMeasure,
		bodies: () => sent.map(({ body }) => body),
	};
};

/** Each row's factor and units, as fields or as text. */
const rows = () =>
	[...document.querySelectorAll(".dm-step")].map((row) =>
		[".dm-factor", ".dm-units"].map((cell) => {
			const found = row.querySelector(cell);
			return found instanceof HTMLInputElement
				? found.value
				: found?.textContent;
		}),
	);
const step = (factor: string) =>
	page.getByRole("group", { name: `Step ${factor}`, exact: true });
const factorOf = (factor: string) =>
	step(factor).getByRole("textbox", { name: "Factor" });
const unitsOf = (factor: string) =>
	step(factor).getByRole("textbox", { name: "Units" });
const cross = (factor: string) =>
	page.getByRole("button", { name: `Remove ${factor}`, exact: true });
const addStep = page.getByRole("button", { name: "Add step" });
const useDefault = page.getByRole("button", { name: "Use default" });
const undo = page.getByRole("button", { name: "Undo" });
const faults = () =>
	page
		.getByRole("alert")
		.elements()
		.map(({ textContent }) => textContent);
/** Somewhere on the page that takes no focus. */
const elsewhere = () => page.getByRole("heading", { name: "Units" }).click();
const focusName = () => {
	const { activeElement } = document;
	return (
		activeElement?.getAttribute("aria-label") ?? activeElement?.textContent
	);
};
const refusal = async () => {
	throw new ApiError(500, "server", "{}");
};
/** Answers each change when it is told to. */
const answers = (each: () => Promise<unknown> = async () => undefined) => {
	const waiting: (() => void)[] = [];
	return {
		answer: async () => {
			await new Promise<void>((resolve) => waiting.push(resolve));
			await each();
		},
		/** Answers the oldest change that waits. */
		next: async () => {
			await expect.poll(() => waiting.length).toBeGreaterThan(0);
			waiting.shift()?.();
		},
	};
};
/** Long enough for what should not happen to have happened. */
const pause = () => new Promise((resolve) => setTimeout(resolve, 50));

// Kills a scale out of order, one that leaves out the measure's own units or puts them out of
// their place, a factor in no units, and a reader offered a control.
test("a reader sees the steps with the measure's own units among them", async () => {
	await show(NANOSECONDS, { edit: false });
	expect(rows()).toEqual([OWN, ...LATENCY]);
	const card = page.getByRole("region", { name: "Units" });
	await expect
		.element(card)
		.toHaveTextContent(/1,000\s*ns\s*microseconds \(µs\)/);
	expect(card.getByRole("textbox").elements()).toEqual([]);
	expect(card.getByRole("button").elements()).toEqual([]);
	close();

	await show("seconds (s)", { edit: false });
	expect(rows()[3]).toEqual(["1", "seconds (s)"]);
	close();

	await show("instructions", { edit: false });
	await expect.element(card).toHaveTextContent(/scale\s*None$/);
});

// Kills a small unit listed after the measure's own, a factor under 0.001 in zeros to be counted, and
// steps of a measure from a server that sends no scale left out.
test("a step under 1 comes before the measure's own units", async () => {
	await show("seconds (s)");
	expect(rows()).toEqual([
		["1e-9", "nanoseconds (ns)"],
		["1e-6", "microseconds (µs)"],
		["0.001", "milliseconds (ms)"],
		["1", "seconds (s)"],
		["60", "minutes (m)"],
		["3,600", "hours (h)"],
	]);
	expect(useDefault.elements()).toEqual([]);
});

// Kills a factor saved at each key, one saved with the rest of the scale left out, and rows that
// keep the order they were typed in.
test("a row is saved once the focus leaves it, in the order of the factors", async () => {
	const { sent } = await show(BITS, { scale: BYTES });
	await factorOf("8").fill("");
	await userEvent.keyboard("8000000");
	await userEvent.tab();
	await userEvent.keyboard("megabytes / second (MB/s)");
	expect(sent).toEqual([]);
	expect(faults()).toEqual([]);

	await elsewhere();
	await expect
		.poll(() => rows())
		.toEqual([
			["1", BITS],
			["8,000", "kilobytes / second (KB/s)"],
			["8,000,000", "megabytes / second (MB/s)"],
		]);
	expect(sent).toEqual([
		{
			method: "PATCH",
			path: "/v0/projects/hashbrown/measures/measure-uuid",
			body: {
				scale: [
					{ factor: 8_000, units: "kilobytes / second (KB/s)" },
					{ factor: 8_000_000, units: "megabytes / second (MB/s)" },
				],
			},
			keepalive: true,
		},
	]);
});

// Kills an Enter that saves nothing, that loses the focus with the row it moves, or that leaves the
// caret at the end, and an Escape that keeps what was typed or saves it.
test("Enter saves a row and keeps the focus in it, and Escape puts it back", async () => {
	const { bodies } = await show(BITS, { scale: BYTES });
	await factorOf("8").fill("80000");
	const field = document.activeElement as HTMLInputElement;
	field.setSelectionRange(2, 2);
	await userEvent.keyboard("{Enter}");
	expect(rows().map(([factor]) => factor)).toEqual(["1", "8,000", "80000"]);
	expect(document.activeElement).toBe(field);
	expect(field.selectionStart).toBe(2);
	expect(bodies()).toHaveLength(1);

	await userEvent.keyboard("7");
	expect(field.value).toBe("807000");
	await userEvent.keyboard("{Escape}");
	expect(field.value).toBe("80000");
	await userEvent.tab();
	expect(rows().at(-1)?.[0]).toBe("80,000");
	await elsewhere();
	expect(bodies()).toHaveLength(1);
});

// Kills units saved half typed by the Enter that ends an input method's word, and put back by its Escape.
test.each(["Enter", "Escape"])(
	"%s is an input method's own while it composes",
	async (key) => {
		const { sent } = await show(BITS, { scale: BYTES });
		await unitsOf("8").fill("バイト");
		document.activeElement?.dispatchEvent(
			new KeyboardEvent("keydown", { key, bubbles: true, isComposing: true }),
		);
		await pause();
		expect(rows()[1]).toEqual(["8", "バイト"]);
		expect(sent).toEqual([]);
	},
);

// Kills commas an editor has to type around, a caret moved by taking them out, and a scale sent
// because they went and came back.
test("a factor loses its commas while the focus is in it", async () => {
	const { sent } = await show(NANOSECONDS);
	await unitsOf("1,000,000").click();
	await userEvent.tab({ shift: true });
	const field = document.activeElement as HTMLInputElement;
	await expect.poll(() => field.value).toBe("1000000");
	expect([field.selectionStart, field.selectionEnd]).toEqual([0, 7]);
	await userEvent.tab();
	expect(field.value).toBe("1,000,000");

	const box = field.getBoundingClientRect();
	// After the last digit, as the text ends at the field's right.
	await userEvent.click(field, {
		position: { x: box.width - 4, y: box.height / 2 },
	});
	await expect.poll(() => field.value).toBe("1000000");
	expect(field.selectionStart).toBe(7);
	await userEvent.keyboard("0{Enter}");
	await expect.element(factorOf("10,000,000")).toHaveValue("10000000");
	expect(sent).toHaveLength(1);
});

// Kills an Add step that leaves the focus behind, a blank row saved or left on the page, one that
// faults before anything is typed in it, and an Enter or Escape on it that loses the focus.
test("Add step opens a row at the end, and an empty one goes", async () => {
	const { bodies } = await show(BITS, { scale: BYTES });
	for (const end of ["{Enter}", "{Escape}"]) {
		await addStep.click();
		expect(focusName()).toBe("Factor");
		expect(rows().at(-1)).toEqual(["", ""]);
		await userEvent.keyboard(end);
		expect(rows()).toHaveLength(3);
		expect(focusName()).toBe("Add step");
	}
	await addStep.click();
	await elsewhere();
	await expect.poll(() => rows()).toHaveLength(3);
	expect(faults()).toEqual([]);

	await addStep.click();
	await userEvent.keyboard("80");
	await userEvent.tab();
	await userEvent.keyboard("tens (10B/s)");
	expect(bodies()).toEqual([]);
	await userEvent.tab();
	expect(focusName()).toBe("Remove 80");
	await userEvent.tab();
	expect(rows()[2]).toEqual(["80", "tens (10B/s)"]);
	expect(focusName()).toBe("Add step");
	expect(bodies()).toEqual([
		{ scale: BYTES.toSpliced(1, 0, { factor: 80, units: "tens (10B/s)" }) },
	]);
});

// Kills a change left unsaved as Add step's blank row takes its place.
test("a press on Add step saves the row it leaves", async () => {
	const { bodies } = await show(BITS, { scale: BYTES });
	await factorOf("8").fill("16");
	await addStep.click();
	await expect.poll(() => rows()).toHaveLength(4);
	expect(bodies()).toEqual([
		{ scale: [{ ...BYTES[0], factor: 16 }, ...BYTES.slice(1)] },
	]);
});

// Kills a fault shown while its row is typed in, one with no word on it, a scale with a fault sent,
// and a valid change of another row lost to it.
test("a fault shows on the row the focus left, and nothing is saved until it is gone", async () => {
	const { bodies } = await show(BITS, { scale: BYTES });
	await factorOf("8").fill("8k");
	expect(faults()).toEqual([]);
	await unitsOf("8,000").click();
	await expect.poll(faults).toEqual(["not a number"]);
	const wrong = factorOf("8k");
	await expect.element(wrong).toHaveAttribute("aria-invalid", "true");
	await expect.element(wrong).toHaveAccessibleDescription("not a number");
	expect(
		page
			.getByRole("textbox")
			.elements()
			.map((field) => field.ariaInvalid),
	).toEqual(["true", null, null, null]);

	await unitsOf("8,000").fill("thousands (KB/s)");
	await elsewhere();
	await wrong.fill("0");
	await expect.poll(faults).toEqual(["not over 0"]);
	await elsewhere();
	expect(bodies()).toEqual([]);

	await factorOf("0").fill("16");
	expect(faults()).toEqual([]);
	await elsewhere();
	await expect.poll(bodies).toEqual([
		{
			scale: [
				{ factor: 16, units: "bytes / second (B/s)" },
				{ factor: 8_000, units: "thousands (KB/s)" },
			],
		},
	]);
});

// Kills an Escape that leaves the change another row's fault held back unsaved.
test("Escape on a fault saves what it held back", async () => {
	const { bodies } = await show(BITS, { scale: BYTES });
	await addStep.click();
	await userEvent.keyboard("5");
	await cross("8").click();
	await expect.poll(faults).toEqual(["no units"]);
	expect(bodies()).toEqual([]);
	await factorOf("5").click();
	await userEvent.keyboard("{Escape}");
	expect(bodies()).toEqual([{ scale: BYTES.slice(1) }]);
	expect(focusName()).toBe("Add step");
});

// Kills a removed step that stays or is not saved, a keyboard left on nothing, and an empty scale
// sent as anything but none.
test("a cross removes its step and hands the focus on", async () => {
	const { bodies } = await show(BITS, { scale: BYTES });
	await cross("8").click();
	expect(focusName()).toBe("Remove 8,000");
	await userEvent.keyboard("{Enter}");
	expect(focusName()).toBe("Add step");
	expect(rows()).toEqual([["1", BITS]]);
	await expect.poll(bodies).toEqual([{ scale: BYTES.slice(1) }, { scale: [] }]);
});

// Kills a ninth step, which the API refuses.
test("a scale holds 8 steps", async () => {
	await show(BITS, {
		scale: Array.from({ length: 7 }, (_, at) => ({
			factor: at + 2,
			units: `x${at}`,
		})),
	});
	await addStep.click();
	const full = page.getByRole("button", { name: "8 of 8 steps" });
	await expect.element(full).toHaveAttribute("aria-disabled", "true");
	await userEvent.keyboard("9");
	await userEvent.tab();
	await userEvent.keyboard("nine");
	await full.click({ force: true });
	expect(rows()).toHaveLength(9);
	await cross("9").click();
	await expect.element(addStep).toBeVisible();
});

// Kills a Use default offered on the default itself, as a blank row is added, or for units with
// none, one that sends the table's steps in place of the API's null, and steps lost to one press.
test("Use default puts the default back, and Undo the steps it took", async () => {
	const { bodies } = await show(NANOSECONDS);
	await addStep.click();
	expect(useDefault.elements()).toEqual([]);
	await cross("1,000").click();
	const changed = rows();
	await useDefault.click();
	expect(rows()).toEqual([OWN, ...LATENCY]);
	expect(focusName()).toBe("Undo");
	await undo.click();
	expect(rows()).toEqual(changed);
	expect(undo.elements()).toEqual([]);
	await expect
		.poll(() =>
			bodies().map(
				(body) => (body as { scale: Scale | null }).scale?.length ?? null,
			),
		)
		.toEqual([4, null, 4]);

	// The next change is what there is to undo no more.
	await useDefault.click();
	await cross("1,000").click();
	expect(undo.elements()).toEqual([]);
	await expect.element(useDefault).toBeVisible();
	close();

	await show("widgets", { scale: BYTES });
	expect(useDefault.elements()).toEqual([]);
});

// Kills a change of the row that the press on Use default leaves, lost to its Undo.
test("Undo brings back the change that the press on Use default left", async () => {
	const { bodies } = await show(NANOSECONDS);
	await factorOf("1,000").fill("5");
	await useDefault.click();
	expect(rows()).toEqual([OWN, ...LATENCY]);
	await undo.click();
	expect(rows()).toEqual([
		OWN,
		["5", "microseconds (µs)"],
		...LATENCY.slice(1),
	]);
	await expect.poll(bodies).toHaveLength(3);
	expect(bodies()[2]).toEqual(bodies()[0]);
});

// Kills a Use default over a fault that was never saved sent to the API, with an Undo that does
// nothing, and an Undo that first saves the row its own press left.
test("Use default and Undo drop the row their press left", async () => {
	const { bodies } = await show(NANOSECONDS);
	await factorOf("1,000").fill("1k");
	await useDefault.click();
	expect(rows()).toEqual([OWN, ...LATENCY]);
	expect(bodies()).toEqual([]);
	expect(undo.elements()).toEqual([]);
	expect(focusName()).toBe("Add step");

	await cross("1,000").click();
	await useDefault.click();
	await factorOf("1,000").fill("5");
	await undo.click();
	expect(rows()).toEqual([OWN, ...LATENCY.slice(1)]);
	await expect.poll(bodies).toHaveLength(3);
	expect(bodies()[2]).toEqual(bodies()[0]);
});

// Kills a refused scale left on the page, one put back in silence, a row lost while it is typed in,
// and a refusal that puts back what a later change took the place of, or what a saved one did.
test("a refused save puts the steps back, but for the row that is typed in", async () => {
	let taken = false;
	const { answer, next: refuse } = answers(refusal);
	const { bodies } = await show(BITS, {
		scale: BYTES,
		answer: async () => {
			if (!taken) {
				await answer();
			}
		},
	});
	await cross("8").click();
	await unitsOf("8,000").fill("typing");
	await refuse();
	await expect
		.poll(() => rows())
		.toEqual([
			["1", BITS],
			["8", "bytes / second (B/s)"],
			["8,000", "typing"],
		]);
	expect(faults()).toEqual([expect.stringMatching(/^Not changed/)]);
	expect(focusName()).toBe("Units");
	await userEvent.keyboard("{Escape}");
	expect(rows()[2]?.[1]).toBe("kilobytes / second (KB/s)");

	await cross("8").click();
	expect(faults()).toEqual([]);
	await cross("8,000").click();
	await refuse();
	await expect.poll(() => bodies()).toHaveLength(3);
	expect(rows()).toHaveLength(1);
	expect(faults()).toEqual([]);
	await refuse();
	await expect.poll(() => rows()).toHaveLength(3);

	taken = true;
	await cross("8").click();
	await expect.poll(() => bodies()).toHaveLength(4);
	expect(rows()).toHaveLength(2);

	taken = false;
	await cross("8,000").click();
	expect(rows()).toHaveLength(1);
	await refuse();
	await expect.poll(() => rows()).toHaveLength(2);
});

// Kills a change sent before the one in front of it is answered, and a read of the first that
// puts back what the second, still on its way, took.
test("changes reach the API one at a time, and a read between them shows neither undone", async () => {
	const { answer, next } = answers();
	const { bodies, setMeasure } = await show(BITS, { scale: BYTES, answer });
	await cross("8").click();
	await cross("8,000").click();
	await pause();
	expect(bodies()).toEqual([{ scale: BYTES.slice(1) }]);
	await next();
	await expect.poll(bodies).toHaveLength(2);
	setMeasure(measureOf(BITS, BYTES.slice(1)));
	await pause();
	expect(rows()).toEqual([["1", BITS]]);
});

/** A real tap, which moves the focus on its mousedown, after the finger has lifted. */
const tap = async (element: Element) => {
	element.scrollIntoView({ block: "center", behavior: "instant" });
	const { left, top, width, height } = element.getBoundingClientRect();
	await commands.touch("touchStart", [
		{ id: 1, x: left + width / 2, y: top + height / 2 },
	]);
	await commands.touch("touchEnd", []);
};

// Kills a row that moves, or a fault that opens, between the two halves of the press that left it,
// which takes the press from the control under it.
test.each([
	["a mouse", 1280, (element: Element) => userEvent.click(element)],
	["a finger", 390, tap],
] as const)(
	"a press of %s lands though the row it leaves is about to move",
	async (_, width, press) => {
		const { bodies } = await show(NANOSECONDS, { width });
		await factorOf("1,000").fill("2e9");
		await press(cross("1,000,000").element());
		await expect
			.poll(() => rows())
			.toEqual([
				OWN,
				LATENCY[2],
				["2,000,000,000", "microseconds (µs)"],
				LATENCY[3],
				LATENCY[4],
			]);
		await expect.poll(bodies).toHaveLength(2);

		// The typing goes in the field that was pressed, though its row moves.
		await factorOf("2,000,000,000").fill("4e12");
		const minutes = unitsOf("60,000,000,000").element() as HTMLInputElement;
		await press(minutes);
		await expect.poll(() => rows().at(-1)?.[1]).toBe("microseconds (µs)");
		expect(document.activeElement).toBe(minutes);
		await userEvent.keyboard("{Escape}");

		await factorOf("1,000,000,000").fill("8k");
		await press(addStep.element());
		await expect.poll(() => rows().at(-1)).toEqual(["", ""]);
		expect(faults()).toEqual(["not a number"]);
	},
);

// Kills a refusal, or a scale read again, that moves the rows while a press is on its way to one.
test("what arrives in a press waits for it", async () => {
	const { answer, next: refuse } = answers(refusal);
	const { setMeasure } = await show(BITS, { scale: BYTES, answer });
	const inPress = async (arrive: () => unknown, before: number) => {
		await userEvent.hover(page.getByRole("heading", { name: "Units" }));
		await commands.mouseDown();
		await arrive();
		await pause();
		expect(rows()).toHaveLength(before);
		await commands.mouseUp();
		await expect.poll(() => rows()).toHaveLength(2);
	};
	await inPress(() => setMeasure(measureOf(BITS, BYTES.slice(1))), 3);
	await cross("8,000").click();
	await inPress(refuse, 1);
});

// Kills a change held back for good by a press that ends with no mouseup.
test.each([
	[
		"a menu",
		async () => {
			await userEvent.hover(page.getByRole("heading", { name: "Units" }));
			await commands.mouseDown("right");
		},
	],
	[
		"a drag",
		async () => {
			await userEvent.hover(page.getByRole("link", { name: "Keys" }).first());
			await commands.mouseDown();
			await userEvent.hover(page.getByRole("heading", { name: "Units" }));
		},
	],
])("a row is saved after a press that %s ends", async (_, press) => {
	const { bodies } = await show(BITS, { scale: BYTES });
	await factorOf("8").fill("16");
	await press();
	await expect.poll(bodies).toHaveLength(1);
	await commands.mouseUp();
});

// Kills a change lost when the press that leaves its row leaves the page.
test("a row is saved when the press that leaves it leaves the page", async () => {
	const { bodies } = await show(BITS, { scale: BYTES });
	await factorOf("8").fill("16");
	await page.getByRole("button", { name: "Leave the page" }).click();
	expect(rows()).toEqual([]);
	await expect.poll(bodies).toHaveLength(1);
	close();

	// Before the press has ended, as Back leaves it.
	const held = await show(BITS, { scale: BYTES });
	await factorOf("8").fill("16");
	await userEvent.hover(page.getByRole("heading", { name: "Units" }));
	await commands.mouseDown();
	close();
	await expect.poll(held.bodies).toHaveLength(1);
});

// Kills a change still held by a press, or by the answer to the one before it, as another document
// takes the page's place, and changes that wait their turn no more if the page stays.
test.each(["beforeunload", "pagehide"])(
	"every change is sent by the page's %s",
	async (type) => {
		const { answer } = answers();
		const { bodies } = await show(BITS, { scale: BYTES, answer });
		await cross("8").click();
		await unitsOf("8,000").fill("thousands (KB/s)");
		await userEvent.hover(page.getByRole("heading", { name: "Units" }));
		await commands.mouseDown();
		await pause();
		expect(bodies()).toHaveLength(1);
		window.dispatchEvent(new Event(type));
		await expect.poll(bodies).toHaveLength(2);
		expect(bodies()[1]).toEqual({
			scale: [{ factor: 8_000, units: "thousands (KB/s)" }],
		});
		await commands.mouseUp();

		await cross("8,000").click();
		await pause();
		expect(bodies()).toHaveLength(2);
	},
);

// Kills a saved scale that the project's other pages, or this one on the way back, do not read again.
test("a saved change marks the rest of the project stale", async () => {
	const { client } = await show(BITS, { scale: BYTES });
	const stale = (project: string) =>
		client.getQueryState(["console", "perf", project])?.isInvalidated;
	for (const project of ["hashbrown", "rosti"]) {
		client.setQueryData(["console", "perf", project], {});
	}
	await cross("8").click();
	await expect.poll(() => stale("hashbrown")).toBe(true);
	expect(stale("rosti")).toBe(false);
});

// Kills a page that keeps the steps it was cached with once the API answers with others, and an
// answer that takes a row away while it is typed in.
test("a scale read again shows, unless a row is typed in", async () => {
	const { setMeasure } = await show(BITS, { scale: BYTES });
	setMeasure(measureOf(BITS, BYTES.slice(1)));
	await expect.poll(() => rows()).toHaveLength(2);
	await factorOf("8,000").fill("5");
	setMeasure(measureOf(BITS, BYTES));
	await pause();
	expect(rows()).toEqual([
		["1", BITS],
		["5", "kilobytes / second (KB/s)"],
	]);
});

// Kills a new row dropped, or a half typed one saved, as its editor looks something up in another window.
test("a row is not left when another window takes the focus", async () => {
	const { sent } = await show(BITS, { scale: BYTES });
	await addStep.click();
	document.activeElement?.dispatchEvent(
		new FocusEvent("focusout", { bubbles: true }),
	);
	await pause();
	expect(rows()).toHaveLength(4);
	expect(sent).toEqual([]);
});

// Kills a target under 44 px on a phone, and a row wider than one.
test.each([390, 320])("the steps fit a phone of %d px", async (width) => {
	await show(NANOSECONDS, { width });
	await cross("1,000").click();
	await addStep.click();
	await userEvent.keyboard("8k");
	await elsewhere();
	await expect.poll(faults).toEqual(["not a number"]);
	const targets = [
		...page.getByRole("textbox").elements(),
		...page.getByRole("button", { name: /^Remove/ }).elements(),
		addStep.element(),
		useDefault.element(),
	];
	expect(targets).toHaveLength(17);
	for (const target of targets) {
		const box = target.getBoundingClientRect();
		expect(box.height).toBeGreaterThanOrEqual(44);
		expect(box.width).toBeGreaterThanOrEqual(44);
		expect(box.right).toBeLessThanOrEqual(width);
	}
	expect(document.documentElement.scrollWidth).toBe(width);
});

// Kills units cut short where the card is narrow, and a card that slides sideways as a field in it
// takes the focus, which cuts the fields at their left.
test.each([1280, 1024, 1000, 768, 390, 360, 320])(
	"the units read whole in a card that fits a page of %d px",
	async (width) => {
		await show(NANOSECONDS, { width });
		await addStep.click();
		const units = [
			...document.querySelectorAll(
				"input.dm-units, .dm-units .ui-trunc > span",
			),
		];
		expect(units).toHaveLength(7);
		for (const each of units) {
			expect(each.scrollWidth).toBeLessThanOrEqual(each.clientWidth);
		}
		const card = page.getByRole("region", { name: "Units" }).element();
		expect(card.scrollWidth).toBe(card.clientWidth);
	},
);

const EIGHT = Array.from({ length: 8 }, (_, at) => ({
	factor: 10 ** (at + 1),
	units: `ten to the ${at + 1} (e${at + 1})`,
}));

test.each([
	[
		"the steps, one with a fault",
		() => show("seconds (s)"),
		async () => {
			await factorOf("60").fill("6o");
			await elsewhere();
			await expect.poll(faults).toEqual(["not a number"]);
		},
	],
	[
		"a scale refused and full",
		() => show(BITS, { scale: EIGHT, answer: refusal }),
		async () => {
			await cross("10").click();
			await expect.poll(faults).toHaveLength(1);
		},
	],
	[
		"a reader's steps",
		() => show(NANOSECONDS, { edit: false }),
		async () => {},
	],
] as const)("%s pass axe in both themes", async (_, open, arrive) => {
	await axeInBothThemes(async (width) => {
		await open();
		await page.viewport(width, 900);
		await arrive();
		return close;
	});
});
