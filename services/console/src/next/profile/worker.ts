import { LIMITS } from "./limits";
import { type Opened, openProfile } from "./open";
import type { Request } from "./read";

// Reads one request, answers it, and is stopped by the page.

const worker = self as unknown as {
	postMessage: (message: "ready" | Opened, transfer?: Transferable[]) => void;
	onmessage: (event: MessageEvent<Request>) => void;
};

worker.onmessage = ({ data }) => {
	openProfile(data.profile, data.base, LIMITS).then(
		(opened) =>
			worker.postMessage(
				opened,
				"flame" in opened ? buffersOf(opened.flame) : [],
			),
		// The page hears an error of the worker, and never a rejection in it.
		reportError,
	);
};
worker.postMessage("ready");

/** Moved to the page, not copied. */
const buffersOf = (flame: object): Transferable[] =>
	Object.values(flame).flatMap((value) =>
		ArrayBuffer.isView(value)
			? [value.buffer as ArrayBuffer]
			: value !== null && typeof value === "object" && !Array.isArray(value)
				? buffersOf(value)
				: [],
	);
