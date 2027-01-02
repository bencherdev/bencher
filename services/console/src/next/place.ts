import { onCleanup } from "solid-js";
import { readJson, write } from "./memory";

/** What a reader scrolls a page with, a press on its scrollbar included. */
export const INPUTS = ["wheel", "touchmove", "keydown", "pointerdown"] as const;

/** How far down the reader left each page of a tab's history, by its entry's key, so a reload loses none. */
const PLACES_KEY = "BENCHER_PLACES";

/** The place that Back or Forward leads to, until the reader goes on from it. */
let place: number | undefined;

/** Ends the way back to the reader's place, for a page that goes to a section itself. */
export const endReturn = () => {
	place = undefined;
};

/**
 * Takes the reader back to where they left the page that Back or Forward opens.
 * The browser alone scrolls while the page they come from is still drawn, so no
 * further down than that one reaches. It also notes a place only once the next
 * page is drawn, by then cut short to that page's length, so this keeps its own.
 * Without the Navigation API, which names the history's entries, the browser
 * scrolls as it did.
 */
export const useReturnToPlace = () => {
	const { navigation } = window;
	if (!navigation) {
		return;
	}
	const places = (readJson(sessionStorage, PLACES_KEY) ?? {}) as Record<
		string,
		number | undefined
	>;
	const entry = () => navigation.currentEntry?.key ?? "";
	let reached = false;
	/** Whether a scroll has left the place since the page last changed its height. */
	let left = false;

	const note = () => {
		// A page left on the way back keeps the place that it has not reached.
		places[entry()] = reached ? window.scrollY : (place ?? window.scrollY);
	};
	const go = () => {
		if (place !== undefined) {
			// Further down, the page has held the reader's rows under new ones.
			if (!reached || window.scrollY < place) {
				window.scrollTo({ top: place });
			}
			reached = window.scrollY + 1 > place;
		}
	};
	// A reload can open the page at its top, and a new entry keep its scroll, which no scroll tells of.
	// The browser's own scroll to the place comes after `popstate` and before the next frame.
	const settle = () =>
		requestAnimationFrame(() => {
			go();
			note();
		});

	const listening = new AbortController();
	const options = { passive: true, signal: listening.signal };
	navigation.addEventListener(
		"currententrychange",
		({ navigationType }) => {
			if (navigationType !== "replace") {
				// A new entry has no place yet.
				place = places[entry()];
				reached = false;
			}
			settle();
		},
		options,
	);
	// The browser moves the page too while it loads, and one that gets shorter for a moment
	// cuts the place, so without an input only a second scroll away is the reader's.
	window.addEventListener(
		"scroll",
		() => {
			note();
			if (reached && place !== undefined && window.scrollY + 1 < place) {
				if (left) {
					endReturn();
				}
				left = true;
				go();
			}
		},
		options,
	);
	for (const type of INPUTS) {
		window.addEventListener(
			type,
			(event) => {
				// A swipe across a trackpad goes Back, and its last events can reach the page it opens.
				// A scroll down or up has small parts across too.
				const { deltaX, deltaY } = event as WheelEvent;
				if (!(Math.abs(deltaX) > Math.abs(deltaY))) {
					endReturn();
				}
			},
			options,
		);
	}
	window.addEventListener(
		"pagehide",
		() => write(sessionStorage, PLACES_KEY, places),
		options,
	);
	// A list draws its next rows once the last ones are on the screen, and a page not yet read grows when its data comes.
	const resized = new ResizeObserver(() => {
		left = false;
		go();
		note();
	});
	resized.observe(document.body);
	settle();
	onCleanup(() => {
		resized.disconnect();
		listening.abort();
		endReturn();
	});
};
