import { describe, expect, test } from "vitest";
import { base64ToBytes, decodeBase64 } from "./base64";

describe("base64", () => {
	test("handles unicode text", () => {
		const input = "Unicode: éèê";
		expect(decodeBase64(Buffer.from(input).toString("base64"))).toBe(input);
	});

	test("base64ToBytes returns Uint8Array", () => {
		const bytes = base64ToBytes(btoa("abc"));
		expect(bytes).toBeInstanceOf(Uint8Array);
		expect(bytes.length).toBe(3);
	});
});
