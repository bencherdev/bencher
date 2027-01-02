import { Route, Router, useNavigate } from "@solidjs/router";
import { createSignal, onMount } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, test } from "vitest";
import { userEvent } from "vitest/browser";
import { endReturn, useReturnToPlace } from "./place";

const PLACE = 2_000;

/** How long the list is. */
const [length, setLength] = createSignal(0);
let dispose = () => {};
let go: ReturnType<typeof useNavigate> = () => {};
let started = "";

/** A page with that much room to scroll. */
const Page = (props: { room: number }) => {
	// As the Console's pages do, it reads its layout as it is drawn, which cuts
	// the place that the browser keeps of a longer page short.
	onMount(() => document.body.getBoundingClientRect());
	return <div style={{ height: `${window.innerHeight + props.room}px` }} />;
};

const mount = () => {
	const root = document.createElement("div");
	document.body.append(root);
	dispose = render(() => {
		useReturnToPlace();
		return (
			<Router
				root={(section) => {
					go = useNavigate();
					return section.children;
				}}
			>
				<Route path="/list" component={() => <Page room={length()} />} />
				<Route path="/run" component={() => <Page room={0} />} />
				<Route path="/plot" component={() => <Page room={PLACE} />} />
			</Router>
		);
	}, root);
};

const top = () => window.scrollY;
const frames = async () => {
	for (let frame = 0; frame < 5; frame += 1) {
		await new Promise(requestAnimationFrame);
	}
};
const shown = (path: string) => expect.poll(() => location.pathname).toBe(path);

beforeEach(async () => {
	started = location.href;
	history.pushState(null, "", "/list");
	setLength(PLACE + 500);
	mount();
	await frames();
	window.scrollTo({ top: PLACE });
	await frames();
	go("/run");
	await shown("/run");
	await expect.poll(top).toBe(0);
});

afterEach(() => {
	history.scrollRestoration = "auto";
	dispose();
	document.body.replaceChildren();
	history.pushState(null, "", started);
	window.scrollTo({ top: 0 });
});

// Kills a page that goes to the place once, before the list has all its rows,
// and one that goes on to it each time the list grows.
test("Back goes as far as the list reaches, and on to the place as the list grows", async () => {
	setLength(300);
	history.back();
	await expect.poll(top).toBe(300);
	setLength(900);
	await expect.poll(top).toBe(900);
	setLength(PLACE + 100);
	await expect.poll(top).toBe(PLACE);

	// The first scroll away that no input made can be the browser's.
	for (const away of [100, 0]) {
		window.scrollTo({ top: away });
		await frames();
	}
	setLength(PLACE + 200);
	await frames();
	expect(top()).toBe(0);
});

// Kills a page that takes each scroll for the reader's: the browser moves the
// page while it loads, and a list that gets shorter for a moment cuts it.
test("the way back goes on after a scroll that no input made, and after a shorter page", async () => {
	setLength(300);
	history.back();
	await expect.poll(top).toBe(300);
	setLength(0);
	await expect.poll(top).toBe(0);
	await frames();
	setLength(600);
	await expect.poll(top).toBe(600);
	window.scrollTo({ top: 100 });
	await frames();
	setLength(PLACE + 100);
	await expect.poll(top).toBe(PLACE);

	setLength(300);
	await expect.poll(top).toBe(300);
	await frames();
	setLength(PLACE + 100);
	await expect.poll(top).toBe(PLACE);

	// Shorter and longer again in 1 frame, as when rows take the place of a loading view.
	// The second time it is as long as before, which no observer of its size tells of.
	for (let time = 0; time < 2; time += 1) {
		setLength(0);
		expect(top()).toBe(0);
		setLength(PLACE + 200);
		await expect.poll(top).toBe(PLACE);
		await frames();
	}
});

// Kills a way back that undoes what a list does to hold its rows in place, and
// one that then still keeps the old place.
test("a list that holds its rows under new ones stays where it put them", async () => {
	history.back();
	await expect.poll(top).toBe(PLACE);
	await frames();
	setLength(PLACE + 540);
	window.scrollBy({ top: 40 });
	await frames();
	expect(top()).toBe(PLACE + 40);

	go("/run");
	await shown("/run");
	await expect.poll(top).toBe(0);
	history.back();
	await expect.poll(top).toBe(PLACE + 40);
});

const wheel = (deltaX: number, deltaY: number) => () =>
	dispatchEvent(new WheelEvent("wheel", { deltaX, deltaY }));

const INPUTS = [
	["the wheel", wheel(0, 10)],
	["a finger", () => dispatchEvent(new Event("touchmove"))],
	["a press", () => userEvent.click(document.body)],
	["a key", () => userEvent.keyboard("{Tab}")],
	["the page itself", endReturn],
] as const;

// Kills a page that takes a reader who has gone on from there to the old place.
test.each(INPUTS)("%s ends the way back", async (_, act) => {
	setLength(300);
	history.back();
	await expect.poll(top).toBe(300);
	await act();
	setLength(PLACE + 500);
	await frames();
	expect(top()).toBe(300);
});

// Kills a page that hears the reader only once it is drawn, and one that takes
// the end of the swipe that went Back for a scroll.
test.each([
	["the wheel", 0, wheel(0, 10)],
	["a wheel a little across", 0, wheel(3, -60)],
	["a swipe across", PLACE, wheel(-40, 3)],
] as const)(
	"%s before the page is drawn leaves the reader at %i",
	async (_, at, act) => {
		setLength(0);
		window.addEventListener("popstate", act, { once: true });
		history.back();
		await shown("/list");
		setLength(PLACE + 500);
		await frames();
		expect(top()).toBe(at);
	},
);

// Kills a place that the page's path names and not its entry.
test("each visit of a list has its own place", async () => {
	go("/list");
	await shown("/list");
	await frames();
	window.scrollTo({ top: 700 });
	await frames();
	go("/run");
	await shown("/run");
	await frames();
	history.back();
	await expect.poll(top).toBe(700);
	// The browser then leaves the page further down than this entry's place.
	history.scrollRestoration = "manual";
	history.go(-2);
	await expect.poll(top).toBe(PLACE);

	history.go(2);
	await expect.poll(top).toBe(700);
});

// Kills a way back that outlives the page it leads to, and one that a link
// pressed before its end takes along.
test("a page that a link opens is at its top, on the way back too", async () => {
	setLength(0);
	history.back();
	await shown("/list");
	await frames();
	go("/plot");
	await shown("/plot");
	await frames();
	expect(top()).toBe(0);

	setLength(PLACE + 500);
	window.addEventListener("popstate", () => go("/plot?next"), { once: true });
	history.back();
	await expect.poll(() => location.search).toBe("?next");
	await frames();
	expect(top()).toBe(0);
});

// Kills a place that a list left on the way back overwrites with how far it got,
// at once or as it gets shorter, also when the key that goes Forward is heard.
test.each([
	["left again", () => {}],
	["left by a key", () => userEvent.keyboard("{Alt}")],
] as const)(
	"a list %s before it reaches the place keeps it",
	async (_, act) => {
		setLength(300);
		history.back();
		await expect.poll(top).toBe(300);
		setLength(200);
		await expect.poll(top).toBe(200);
		await frames();
		await act();
		history.forward();
		await shown("/run");
		await expect.poll(top).toBe(0);

		setLength(PLACE + 500);
		history.back();
		await expect.poll(top).toBe(PLACE);
	},
);

// Kills a place that outlives a reader who stays further up, without a scroll,
// while the list grows.
test("Back returns to where the reader stopped the way back", async () => {
	setLength(300);
	history.back();
	await expect.poll(top).toBe(300);
	await userEvent.click(document.body);
	setLength(PLACE + 500);
	await frames();
	go("/run");
	await shown("/run");
	await expect.poll(top).toBe(0);
	history.back();
	await expect.poll(top).toBe(300);
	await frames();
	expect(top()).toBe(300);
});

// Kills a way back that ends when the page writes its own view into its URL, and
// one that this starts again after the reader has ended it.
test("a page that replaces its own URL neither ends nor starts the way back", async () => {
	setLength(300);
	history.back();
	await expect.poll(top).toBe(300);
	go("/list?view", { scroll: false, replace: true });
	await expect.poll(() => location.search).toBe("?view");
	setLength(PLACE + 500);
	await expect.poll(top).toBe(PLACE);

	setLength(300);
	await expect.poll(top).toBe(300);
	await frames();
	await userEvent.click(document.body);
	go("/list?all", { scroll: false, replace: true });
	await expect.poll(() => location.search).toBe("?all");
	setLength(PLACE + 500);
	await frames();
	expect(top()).toBe(300);
});

// Kills a place that only a scroll sets, which a change of the list's search is not.
test("Back returns to a list whose search the reader changed on the way", async () => {
	history.back();
	await expect.poll(top).toBe(PLACE);
	await frames();
	go("/list?all", { scroll: false });
	await expect.poll(() => location.search).toBe("?all");
	// No reader leaves in the frame that the new search comes in.
	await frames();
	expect(top()).toBe(PLACE);
	go("/run");
	await shown("/run");
	await expect.poll(top).toBe(0);
	history.back();
	await expect.poll(top).toBe(PLACE);
});

/** What a reload leaves of the page: its history and what the tab keeps. */
const reload = async () => {
	dispatchEvent(new PageTransitionEvent("pagehide"));
	dispose();
	window.scrollTo({ top: 0 });
	await frames();
	mount();
	await frames();
};

// Kills places that only the document keeps, and an old one that outlives a
// reload which opens the list at its top.
test("Back returns to the place after a reload, and to the top after one of the list", async () => {
	await reload();
	history.back();
	await expect.poll(top).toBe(PLACE);

	await reload();
	expect(top()).toBe(0);
	go("/run");
	await shown("/run");
	history.back();
	await shown("/list");
	await frames();
	expect(top()).toBe(0);
});
