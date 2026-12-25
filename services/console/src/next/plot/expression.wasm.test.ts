import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expression_variables, initSync } from "bencher_valid";
import { describe, expect, test } from "vitest";

const WASM = fileURLToPath(
	new URL(
		"../../../../../lib/bencher_valid/pkg/bencher_valid_bg.wasm",
		import.meta.url,
	),
);
const wasmReady = existsSync(WASM);
if (wasmReady) {
	initSync({ module: readFileSync(WASM) });
}

describe.skipIf(!wasmReady)("expression_variables", () => {
	test("returns the variables", () => {
		expect(expression_variables("1e9 * input_bytes / latency")).toEqual([
			"input_bytes",
			"latency",
		]);
	});

	test.each([
		["1e9 *", "unexpected end"],
		["log(latency)", "log is not a function"],
		["(".repeat(256), "unexpected end"],
		["1".repeat(312), "312 of 256"],
	])("throws what is wrong with %j", (expression, fault) => {
		expect(() => expression_variables(expression)).toThrow(new Error(fault));
	});
});
