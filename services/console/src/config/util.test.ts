import { describe, expect, test } from "vitest";
import { parentPath } from "./util";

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
