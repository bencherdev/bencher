import { onCleanup, onMount } from "solid-js";

// A tap moves the focus on its mousedown, after its pointerup. A context menu
// or a drag ends a press with no mouseup.
const ENDS = ["mouseup", "contextmenu", "dragstart"] as const;

// A browser can drop a request made between these two, even one that asks to
// outlive the page, so what waits goes at the first. Not every browser has it.
const LEAVES = ["beforeunload", "pagehide"] as const;

/**
 * Follows a press anywhere on the page. What would move the page waits for
 * `ended`, or the control under a press leaves before the press lands on it.
 * A press can also follow a link to another document, which takes the page's
 * place before that wait is over.
 */
export const createPress = () => {
	let pressed = false;
	let waiting: (() => void)[] = [];
	const land = () => {
		const each = waiting;
		waiting = [];
		for (const go of each) {
			go();
		}
	};
	const start = () => {
		pressed = true;
	};
	const end = () => {
		pressed = false;
		// The press's click comes after its mouseup, in the same task.
		setTimeout(land);
	};
	let leave = () => {};
	let left: Promise<void>;
	const stay = () => {
		left = new Promise((resolve) => {
			leave = resolve;
		});
	};
	stay();
	const hide = () => {
		pressed = false;
		land();
		leave();
		// The page can stay, or come back as it was.
		setTimeout(stay);
	};
	onMount(() => {
		for (const type of LEAVES) {
			window.addEventListener(type, hide);
		}
		document.addEventListener("mousedown", start, true);
		for (const type of ENDS) {
			document.addEventListener(type, end, true);
		}
	});
	onCleanup(() => {
		for (const type of LEAVES) {
			window.removeEventListener(type, hide);
		}
		document.removeEventListener("mousedown", start, true);
		for (const type of ENDS) {
			document.removeEventListener(type, end, true);
		}
		land();
	});
	return {
		/** Resolves once no press is on its way to a control. */
		ended: () =>
			new Promise<void>((resolve) => {
				if (pressed) {
					waiting.push(resolve);
				} else {
					resolve();
				}
			}),
		/** Resolves once another document is about to take the page's place. */
		left: () => left,
	};
};
