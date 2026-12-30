import { batch } from "solid-js";

/** Reads an element's layout and returns what to write because of it, if anything. */
type Read = () => (() => void) | undefined;

const reads = new Map<Element, Set<Read>>();
let observer: ResizeObserver | undefined;
let delivering = false;

// Every read comes before any write, so one pass costs one layout.
const run = (elements: Iterable<Element>) => {
	const writes = [...elements].flatMap((element) =>
		[...(reads.get(element) ?? [])].map((read) => read()),
	);
	delivering = true;
	batch(() => {
		for (const write of writes) {
			write?.();
		}
	});
	delivering = false;
};

const deliver = (entries: ResizeObserverEntry[]) => {
	const elements = entries.map((entry) => entry.target);
	const root = document.documentElement;
	// A write to what is in the page can resize the page, which this pass tells
	// no watcher of and reports as an error, so the root sits it out, though a
	// pass with the root alone can still end in that error.
	if (reads.has(root) && elements.some((element) => element !== root)) {
		observer?.unobserve(root);
		requestAnimationFrame(() => {
			if (reads.has(root)) {
				observer?.observe(root);
			}
		});
	}
	run(elements);
};

/**
 * One ResizeObserver for the whole design system. A write must not resize an
 * observed element in the same frame; one that might waits for the next. The
 * root element's width is the page's, so it also tells of a scroll bar that
 * comes or goes, for which the window sends no resize. A watcher that joins an
 * element already observed gets no first notice. Returns the cleanup.
 */
export const watchSize = (element: Element, read: Read) => {
	if (observer === undefined) {
		observer = new ResizeObserver(deliver);
		// A web font that lands can change a text's width without resizing its box.
		document.fonts?.addEventListener("loadingdone", () => run(reads.keys()));
	}
	const own = reads.get(element) ?? new Set();
	reads.set(element, own.add(read));
	const start = () => {
		if (own.has(read)) {
			observer?.observe(element);
		}
	};
	// Observed from inside a delivery, its first notice would be skipped.
	if (delivering) {
		requestAnimationFrame(start);
	} else {
		start();
	}
	return () => {
		if (own.delete(read) && own.size === 0) {
			reads.delete(element);
			observer?.unobserve(element);
		}
	};
};
