import { expect, test } from "vitest";
import { READER_KEY } from "./reader";
import { readerMark } from "./readerMark";

const hint = { uuid: "u", slug: "muriel-bagge", name: "Muriel Bagge" };

/** Whether the first script marks a reader, with this hint stored. */
const marks = (stored: string | undefined) => {
	const marked: string[] = [];
	new Function("localStorage", "document", readerMark)(
		{
			getItem: (key: string) => (key === READER_KEY ? (stored ?? null) : null),
		},
		{
			documentElement: {
				setAttribute: (name: string) => marked.push(name),
			},
		},
	);
	return marked.includes("data-reader");
};

// Kills a first paint that marks a partial or broken hint as a reader, which
// the app then reads as no one, so the bar flickers from the avatar to Sign in.
test("marks only a hint the app reads as a reader", () => {
	expect(marks(JSON.stringify(hint))).toBe(true);
	for (const stored of [
		undefined,
		"{",
		"null",
		JSON.stringify({ uuid: "u" }),
		JSON.stringify({ ...hint, slug: "" }),
		JSON.stringify({ ...hint, name: 7 }),
	]) {
		expect(marks(stored), String(stored)).toBe(false);
	}
});
