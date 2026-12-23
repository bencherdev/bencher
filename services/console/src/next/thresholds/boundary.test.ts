import { describe, expect, test } from "vitest";
import { isExact, recommendedBoundary } from "./boundary";

describe("recommendedBoundary", () => {
	const criterion = { adapter: "rust_criterion", measure: "latency" };

	// Kills a shared runner or an unknown machine held to 5%, which its noise crosses,
	// and a Bare Metal runner allowed 20%, which hides a real regression.
	test("follows the machine", () => {
		expect(recommendedBoundary({ ...criterion, bareMetal: true })).toBe("0.05");
		expect(recommendedBoundary({ ...criterion, bareMetal: false })).toBe(
			"0.20",
		);
		expect(recommendedBoundary(criterion)).toBe("0.20");
	});

	// Kills a size or an instruction count allowed 20% because its runner is shared.
	test("holds an exact result to 5% on every machine", () => {
		for (const exact of [
			{ adapter: "json", measure: "file-size" },
			{ adapter: "rust_iai", measure: "instructions" },
			{ adapter: "rust_gungraun_json", measure: "instructions" },
		]) {
			expect(isExact(exact)).toBe(true);
			expect(recommendedBoundary(exact)).toBe("0.05");
		}
		expect(isExact(criterion)).toBe(false);
	});
});
