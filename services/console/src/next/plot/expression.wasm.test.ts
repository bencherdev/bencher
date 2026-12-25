import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { built_in_units, initSync, read_expression } from "bencher_valid";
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

describe.skipIf(!wasmReady)("read_expression", () => {
	const read = (text: string) => JSON.parse(read_expression(text));

	test("reads the variables of an expression, and the one it is", () => {
		expect(read("1e9 * input_bytes / latency")).toEqual({
			names: ["input_bytes", "latency"],
			calculation: expect.any(String),
		});
		expect(read(" (latency) ")).toMatchObject({ identity: "latency" });
	});

	test.each([
		["1e9 *", "unexpected end"],
		["log(latency)", "log is not a function"],
		["(".repeat(256), "unexpected end"],
		["1".repeat(312), "312 of 256"],
	])("says what is wrong with %j", (expression, fault) => {
		expect(read(expression)).toEqual({ names: [], fault });
	});

	test("gives 2 expressions that calculate the same 1 calculation", () => {
		const { calculation } = read("1e9/latency");
		expect(read("(1000000000) / latency").calculation).toBe(calculation);
		expect(read("latency / 1e9").calculation).not.toBe(calculation);
	});
});

test.skipIf(!wasmReady)(
	"built_in_units lists the units of the built-in measures",
	() => {
		expect(built_in_units().split("\n")).toEqual(
			expect.arrayContaining(["nanoseconds (ns)", "cycles", "responses"]),
		);
	},
);
