// @vitest-environment happy-dom
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { initSync } from "bencher_valid";
import { describe, expect, test } from "vitest";
import {
	validBoundary,
	validCdfBoundary,
	validEmail,
	validIqrBoundary,
	validIndex,
	validJwt,
	validModel,
	validPercentageBoundary,
	validPlanLevel,
	validResourceName,
	validSampleSize,
	validSlug,
	validUserName,
	validWindow,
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

	describe("validWindow", () => {
		test("accepts valid window value", () => {
			expect(validWindow(1)).toBe(true);
			expect(validWindow(10)).toBe(true);
		});

		test("rejects zero", () => {
			expect(validWindow(0)).toBe(false);
		});

		test("rejects undefined", () => {
			expect(validWindow(undefined)).toBe(false);
		});
	});

	describe("validIndex", () => {
		test("accepts valid index", () => {
			expect(validIndex(0)).toBe(true);
			expect(validIndex(1)).toBe(true);
		});

		test("rejects undefined", () => {
			expect(validIndex(undefined)).toBe(false);
		});
	});

	describe("validBoundary", () => {
		test("accepts valid boundary", () => {
			expect(validBoundary("1.5")).toBe(true);
		});

		test("rejects empty string", () => {
			expect(validBoundary("")).toBe(false);
		});
	});

	describe("validPercentageBoundary", () => {
		test("accepts valid percentage boundary", () => {
			expect(validPercentageBoundary("0.5")).toBe(true);
		});

		test("rejects empty string", () => {
			expect(validPercentageBoundary("")).toBe(false);
		});
	});

	describe("validCdfBoundary", () => {
		test("accepts valid CDF boundary", () => {
			expect(validCdfBoundary("0.95")).toBe(true);
		});

		test("rejects empty string", () => {
			expect(validCdfBoundary("")).toBe(false);
		});
	});

	describe("validIqrBoundary", () => {
		test("accepts valid IQR boundary", () => {
			expect(validIqrBoundary("1.5")).toBe(true);
		});

		test("rejects empty string", () => {
			expect(validIqrBoundary("")).toBe(false);
		});
	});

	describe("validSampleSize", () => {
		test("accepts valid sample size", () => {
			expect(validSampleSize("2")).toBe(true);
			expect(validSampleSize("30")).toBe(true);
		});

		test("rejects empty string", () => {
			expect(validSampleSize("")).toBe(false);
		});
	});

	describe("validModel", () => {
		test("rejects null", () => {
			// biome-ignore lint/suspicious/noExplicitAny: testing wrong type
			expect(validModel(null as any)).toBe(false);
		});

		test("rejects non-object", () => {
			// biome-ignore lint/suspicious/noExplicitAny: testing wrong type
			expect(validModel("string" as any)).toBe(false);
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
