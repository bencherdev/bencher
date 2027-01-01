import { expect, test } from "vitest";
import { PROMISE_KEY, claimPromise } from "./promise";

const memory = () => {
	const kept = new Map<string, string>();
	return {
		getItem: (key: string) => kept.get(key) ?? null,
		setItem: (key: string, value: string) => void kept.set(key, value),
	};
};

// Kills a promise of the CLI that sends the browser twice, a second one that
// does not send it, and one request's promise that uses up another's.
test("each promise is used once, for its own request", () => {
	const storage = memory();
	expect(claimPromise(storage, "a", 1)).toBeDefined();
	expect(claimPromise(storage, "a", 1)).toBeUndefined();
	expect(claimPromise(storage, "a", 2)).toBeDefined();
	expect(claimPromise(storage, "b", 1)).toBeDefined();
	expect(claimPromise(storage, "a", 1)).toBeUndefined();
});

// Kills a promise that is lost with a code that did not come, and one that
// comes back over a later one, which another tab used.
test("a promise that sent nobody can be used again", () => {
	const storage = memory();
	claimPromise(storage, "a", 1);
	claimPromise(storage, "a", 2)?.();
	expect(claimPromise(storage, "a", 1)).toBeUndefined();
	const release = claimPromise(storage, "a", 2);
	claimPromise(storage, "a", 3);
	release?.();
	expect(claimPromise(storage, "a", 3)).toBeUndefined();
});

// Kills a store that grows with every setup.
test("only the newest requests are kept", () => {
	const storage = memory();
	for (let request = 0; request < 40; request++) {
		claimPromise(storage, `request-${request}`, 1);
	}
	const kept = Object.keys(JSON.parse(storage.getItem(PROMISE_KEY) ?? "{}"));
	expect(kept).toHaveLength(32);
	expect(kept.at(-1)).toBe("request-39");
});

// Kills a browser that keeps nothing and is caught by one promise again and again.
test("a browser that refuses storage still uses a promise once", () => {
	const storage = {
		getItem: () => {
			throw new Error("refused");
		},
		setItem: () => {
			throw new Error("refused");
		},
	};
	expect(claimPromise(storage, "refused", 3)).toBeDefined();
	expect(claimPromise(storage, "refused", 3)).toBeUndefined();
});
