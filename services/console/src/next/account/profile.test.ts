import { describe, expect, test } from "vitest";
import { type Draft, patchOf, problemsOf } from "./profile";

const SAVED: Draft = {
	name: "Muriel Bagge",
	slug: "muriel-bagge",
	email: "muriel@nowhere.example",
	time_zone: "UTC",
	digest: "daily",
	digest_hour: 0,
	usage_alert: "immediate",
};

describe("patchOf", () => {
	// Kills a patch that sends a field the reader left alone, keeps the
	// spaces around what they typed, or counts an untouched form as a change.
	test("holds only what changed, trimmed", () => {
		expect(patchOf(SAVED, { ...SAVED })).toBeUndefined();
		expect(
			patchOf(SAVED, {
				...SAVED,
				name: " Muriel Courage ",
				email: " m@c.example ",
			}),
		).toEqual({ name: "Muriel Courage", email: "m@c.example" });
		expect(
			patchOf(SAVED, { ...SAVED, name: " Muriel Bagge " }),
		).toBeUndefined();
	});

	// Kills a digest setting the reader changed that never reaches the patch.
	test("holds the time zone and the digest the reader changed", () => {
		expect(
			patchOf(SAVED, {
				...SAVED,
				time_zone: "Asia/Kolkata",
				digest: "never",
				digest_hour: 7,
			}),
		).toEqual({ time_zone: "Asia/Kolkata", digest: "never", digest_hour: 7 });
	});
});

describe("problemsOf", () => {
	// Kills an email that can be saved empty, and a valid form held back.
	test("an email is required", () => {
		expect(problemsOf({ ...SAVED, email: " " }).email).toBeDefined();
		expect(problemsOf(SAVED)).toEqual({
			name: undefined,
			slug: undefined,
			email: undefined,
		});
	});
});
