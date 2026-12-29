import { expect, test } from "vitest";
import { type Facts, setupOf } from "./fixtures";
import { isReplacedKeyOpen } from "./replaced";

// Kills a key that nobody stores although CI waits for it, and one that waits
// for good although CI works without it.
test.each([
	["no job has signed in", { change: "drop_key" }, true],
	["the access has ended", { access: "removed" }, true],
	["a job has signed in", {}, false],
	["a job has signed in, and still waits", { change: "detach" }, false],
	["it is checked", { change: "drop_key", check: "done" }, false],
	[
		"it is checked, and the access has ended",
		{ access: "removed", check: "done" },
		false,
	],
	["something used the key", { change: "drop_key", key: "used" }, false],
] satisfies [string, Facts, boolean][])(
	"a key that CI access came in place of: %s",
	(_, facts, isOpen) => {
		expect(isReplacedKeyOpen(setupOf({ key: "replaced", ...facts }))).toBe(
			isOpen,
		);
	},
);
