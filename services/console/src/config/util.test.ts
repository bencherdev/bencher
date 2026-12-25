import { describe, expect, test } from "vitest";
import { fmtDateTime, parentPath } from "./util";

describe("parentPath", () => {
	test("returns parent of nested path", () => {
		expect(parentPath("/console/projects/my-project")).toBe(
			"/console/projects",
		);
	});

	test("returns empty string for root-level path", () => {
		expect(parentPath("/projects")).toBe("");
	});
});

describe("fmtDateTime", () => {
	test("formats valid date-time string", () => {
		const result = fmtDateTime("2024-01-15T12:00:00Z");
		expect(result).toContain("2024");
		expect(result).toContain("January");
		expect(result).toContain("15");
	});
});
