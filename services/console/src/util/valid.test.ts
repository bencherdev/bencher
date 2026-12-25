import { describe, expect, test } from "vitest";
import { validOptionString, validString } from "./valid";

describe("validString", () => {
	test("passes input through validator after trimming", () => {
		const alwaysTrue = () => true;
		expect(validString("  hello  ", alwaysTrue)).toBe(true);
	});

	test("trims whitespace before validating", () => {
		const isHello = (s: string) => s === "hello";
		expect(validString("  hello  ", isHello)).toBe(true);
	});

	test("returns false when validator rejects", () => {
		const alwaysFalse = () => false;
		expect(validString("test", alwaysFalse)).toBe(false);
	});
});

describe("validOptionString", () => {
	test("returns false for undefined", () => {
		expect(validOptionString(undefined, () => true)).toBe(false);
	});

	test("returns false for null", () => {
		expect(validOptionString(null, () => true)).toBe(false);
	});

	test("returns false for empty string", () => {
		expect(validOptionString("", () => true)).toBe(false);
	});

	test("delegates to validator for non-empty string", () => {
		expect(validOptionString("test", () => true)).toBe(true);
		expect(validOptionString("test", () => false)).toBe(false);
	});
});
