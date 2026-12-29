// @vitest-environment happy-dom
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { initSync } from "bencher_valid";
import { describe, expect, test } from "vitest";
import {
	validEmail,
	validJwt,
	validPlanLevel,
	validResourceName,
	validSlug,
	validUserName,
} from "./valid";

const WASM = join(
	import.meta.dirname,
	"../../../../lib/bencher_valid/pkg/bencher_valid_bg.wasm",
);
const wasmReady = existsSync(WASM)
	? initSync({ module: readFileSync(WASM) })
	: undefined;

describe.skipIf(!wasmReady)("WASM validators", () => {
	const fakeJwt =
		"eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkpvaG4gRG9lIiwiaWF0IjoxNTE2MjM5MDIyfQ.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

	describe("validUserName", () => {
		test("accepts valid name", () => {
			expect(validUserName("Everett")).toBe(true);
		});

		test("rejects empty string", () => {
			expect(validUserName("")).toBe(false);
		});
	});

	describe("validResourceName", () => {
		test("accepts valid resource name", () => {
			expect(validResourceName("My Project")).toBe(true);
		});

		test("rejects empty string", () => {
			expect(validResourceName("")).toBe(false);
		});
	});

	describe("validSlug", () => {
		test("accepts valid slug", () => {
			expect(validSlug("my-project")).toBe(true);
			expect(validSlug("project123")).toBe(true);
		});

		test("rejects null", () => {
			expect(validSlug(null)).toBe(false);
		});

		test("rejects undefined", () => {
			expect(validSlug(undefined)).toBe(false);
		});

		test("rejects empty string", () => {
			expect(validSlug("")).toBe(false);
		});

		test("rejects slug with spaces", () => {
			expect(validSlug("my project")).toBe(false);
		});
	});

	describe("validEmail", () => {
		test("accepts valid email", () => {
			expect(validEmail("user@example.com")).toBe(true);
		});

		test("rejects invalid email", () => {
			expect(validEmail("not-an-email")).toBe(false);
		});

		test("rejects null", () => {
			expect(validEmail(null)).toBe(false);
		});

		test("rejects undefined", () => {
			expect(validEmail(undefined)).toBe(false);
		});

		test("rejects empty string", () => {
			expect(validEmail("")).toBe(false);
		});
	});

	describe("validJwt", () => {
		test("accepts valid JWT", () => {
			expect(validJwt(fakeJwt)).toBe(true);
		});

		test("rejects invalid JWT", () => {
			expect(validJwt("not.a.jwt")).toBe(false);
		});

		test("rejects null", () => {
			expect(validJwt(null)).toBe(false);
		});
	});

	describe("validPlanLevel", () => {
		test("accepts valid plan levels", () => {
			expect(validPlanLevel("free")).toBe(true);
			expect(validPlanLevel("pro")).toBe(true);
			expect(validPlanLevel("enterprise")).toBe(true);
		});

		test("rejects invalid level", () => {
			expect(validPlanLevel("premium")).toBe(false);
			expect(validPlanLevel("team")).toBe(false);
		});

		test("rejects null", () => {
			expect(validPlanLevel(null)).toBe(false);
		});

		test("rejects undefined", () => {
			expect(validPlanLevel(undefined)).toBe(false);
		});
	});
});
