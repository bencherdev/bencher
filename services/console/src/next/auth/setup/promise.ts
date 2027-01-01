import { readJson } from "../../memory";

/**
 * The last promise to listen, of each request's CLI, that sent this browser
 * there. A promise sends the browser once, whichever tab it is in, so a CLI
 * that was killed cannot catch it twice.
 */
export const PROMISE_KEY = "BENCHER_SETUP_PROMISES";
const NEWEST = 32;

type Storage = Pick<globalThis.Storage, "getItem" | "setItem">;

/** What a browser that refuses storage has used, for as long as the page is open. */
const unkept = new Map<string, number>();

const kept = (storage: Storage) => {
	try {
		return (readJson(storage, PROMISE_KEY) ?? {}) as Record<string, number>;
	} catch {
		return {};
	}
};

/** The last promise that `request` used, or 0. */
const usedPromise = (storage: Storage, request: string) =>
	Math.max(kept(storage)[request] ?? 0, unkept.get(request) ?? 0);

const keepPromise = (storage: Storage, request: string, promise: number) => {
	const { [request]: _, ...rest } = kept(storage);
	const newest = Object.entries({ ...rest, [request]: promise }).slice(-NEWEST);
	try {
		storage.setItem(PROMISE_KEY, JSON.stringify(Object.fromEntries(newest)));
		unkept.delete(request);
	} catch {
		unkept.set(request, promise);
	}
};

/**
 * Use up `promise`, and each one before it, unless this browser has. The answer
 * gives it back, for a browser that it sent nowhere, unless a later one is used
 * by then.
 */
export const claimPromise = (
	storage: Storage,
	request: string,
	promise: number,
): (() => void) | undefined => {
	const used = usedPromise(storage, request);
	if (promise <= used) {
		return undefined;
	}
	keepPromise(storage, request, promise);
	return () => {
		if (usedPromise(storage, request) === promise) {
			keepPromise(storage, request, used);
		}
	};
};
