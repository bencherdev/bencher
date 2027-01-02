// @vitest-environment happy-dom
import { describe, expect, test } from "vitest";
import { forwardParams } from "./notify";

describe("forwardParams", () => {
	test("returns pathname when both params are null", () => {
		expect(forwardParams("/console", null, null)).toBe("/console");
	});

	test("returns pathname when both params are empty", () => {
		expect(forwardParams("/console", [], [])).toBe("/console");
	});

	test("sets params from setParams", () => {
		const result = forwardParams("/console", null, [["foo", "bar"]]);
		expect(result).toBe("/console?foo=bar");
	});

	test("sets multiple params", () => {
		const result = forwardParams("/path", null, [
			["a", "1"],
			["b", "2"],
		]);
		expect(result).toContain("a=1");
		expect(result).toContain("b=2");
	});
});
