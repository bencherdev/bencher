import { createHash } from "node:crypto";
import { describe, expect, test } from "vitest";
import {
	type ApiOperation,
	apiGroups,
	openapiOperation,
	requestContent,
	requestExample,
	requestShape,
	responseExample,
	responseOf,
	responseShape,
} from "./api";
import { type Field, type Shape, everyField, parameterFields } from "./fields";

const operations = apiGroups().flatMap((group) => group.operations);
const specOf = (id: string) => {
	const operation = operations.find((each) => each.operation_id === id);
	return openapiOperation(operation as ApiOperation);
};
const named = (shape: Shape | undefined, name: string) =>
	shape?.fields.find((field) => field.name === name);
const required = (fields: readonly Field[] = []) =>
	fields.filter((field) => field.required).map(({ name }) => name);

describe("a request's fields", () => {
	// Kills a body the page shows no field of, as a patch with more than 2 forms was.
	test("list something for every operation that takes JSON", () => {
		const empty = operations
			.filter((operation) => {
				const spec = openapiOperation(operation);
				return (
					requestContent(spec)?.type === "application/json" &&
					everyField(requestShape(spec)).length === 0
				);
			})
			.map(({ operation_id }) => operation_id);
		expect(empty).toEqual([]);
	});

	// Kills 2 forms of a union drawn as 1 object, which the API refuses, a form
	// that lost its own Required marks, and a form with no text to tell it by.
	test("keep each form of a union apart", () => {
		for (const id of ["run_post", "proj_report_post"]) {
			const models = named(
				named(requestShape(specOf(id)), "thresholds"),
				"models",
			);
			expect(models?.types).toEqual(["object", "object[]"]);
			expect(models?.fields).toEqual([]);
			const [map, list, ...others] = models?.forms ?? [];
			expect(others).toEqual([]);
			expect(map?.description).toContain("BMF version 0");
			expect(required(map?.fields)).toEqual(["test"]);
			expect(list?.description).toContain("BMF version 1");
			expect(list?.fields.map(({ name }) => name)).toEqual([
				"measure",
				"metric",
				"model",
				"parameters",
			]);
			expect(required(list?.fields)).toEqual(["measure", "metric", "model"]);
		}
	});

	// Kills a union anywhere in the API that is drawn as 1 object again.
	test("never mix the forms of any union", () => {
		const several = operations.flatMap((operation) => {
			const spec = openapiOperation(operation);
			return [requestShape(spec), responseShape(spec)].flatMap((shape) =>
				[shape, ...everyField(shape)]
					.filter(({ forms }) => forms.length > 0)
					.map(({ fields, forms }) => {
						expect(fields, operation.operation_id).toEqual([]);
						expect(forms.length, operation.operation_id).toBeGreaterThan(1);
						return operation.operation_id;
					}),
			);
		});
		expect(new Set(several)).toEqual(
			new Set([
				"run_post",
				"proj_report_post",
				"proj_threshold_put",
				// What a variable of a formula reads: a metric of a measure, or a parameter.
				"proj_plot_post",
				"proj_plot_patch",
			]),
		);
	});

	// Kills an update that does not say how to remove a threshold's models.
	test("say what null does to a threshold", () => {
		const [set, remove] = requestShape(specOf("proj_threshold_put")).forms;
		const removal = remove?.fields.find(({ name }) => name === "test");
		expect(removal?.types).toEqual(["null"]);
		expect(removal?.oneOf).toEqual([]);
		expect(removal?.description).toContain("`null` to remove the model");
		for (const form of [set, remove]) {
			expect(
				form?.fields.find(({ name }) => name === "changepoint_model")
					?.description,
			).toContain("`null` to remove it");
		}
	});

	// Kills an optional field marked as required because it cannot be null.
	test("are required only where the spec says so", () => {
		const plot = requestShape(specOf("proj_plot_post"));
		expect(named(plot, "points")?.required).toBe(false);
		expect(named(plot, "y_axis")?.required).toBe(false);
		expect(named(plot, "window")?.required).toBe(true);
		const patch = requestShape(specOf("project_patch"));
		expect(patch.fields.length).toBeGreaterThan(0);
		expect(required(patch.fields)).toEqual([]);
	});
});

describe("each field", () => {
	const all = operations.flatMap((operation) => {
		const spec = openapiOperation(operation);
		return [
			...parameterFields(spec, "path"),
			...parameterFields(spec, "query"),
			...everyField(requestShape(spec)),
			...everyField(responseShape(spec)),
		];
	});

	// Kills a field with no type, as each slug or UUID was, and a type listed twice.
	test("says what it holds, once", () => {
		expect(all.length).toBeGreaterThan(1000);
		for (const { name, types } of all) {
			expect(types.length, name).toBeGreaterThan(0);
			expect(new Set(types).size, `${name}: ${types}`).toBe(types.length);
		}
	});

	// Kills a direction said to default to `asc` on a list that starts at its
	// newest, and a sort said to default to the first of several.
	test("gives no default the spec leaves to the server", () => {
		const direction = parameterFields(specOf("proj_reports_get"), "query").find(
			({ name }) => name === "direction",
		);
		expect(direction?.oneOf).toEqual(["asc", "desc"]);
		expect(direction?.fallback).toBeUndefined();
		const sorts = operations.flatMap((operation) =>
			parameterFields(openapiOperation(operation), "query").filter(
				({ name, oneOf }) => name === "sort" && oneOf.length > 1,
			),
		);
		expect(sorts.length).toBeGreaterThan(5);
		expect(sorts.filter(({ fallback }) => fallback !== undefined)).toEqual([]);
	});
});

describe("a request's example", () => {
	const examples = operations.flatMap((operation) => {
		const example = requestExample(openapiOperation(operation));
		return example === undefined
			? []
			: [[operation.operation_id, JSON.parse(example)] as const];
	});

	// Kills an operation whose `curl` sends a body that the page never shows.
	test("is there for every body, with each field it requires", () => {
		expect(examples.map(([id]) => id)).toEqual(
			operations
				.filter(
					(operation) =>
						requestContent(openapiOperation(operation))?.type ===
						"application/json",
				)
				.map(({ operation_id }) => operation_id),
		);
		for (const [id, example] of examples) {
			const { fields, forms } = requestShape(specOf(id));
			expect(Object.keys(example).length, id).toBeGreaterThan(0);
			expect(Object.keys(example), id).toEqual(
				expect.arrayContaining(required(forms[0]?.fields ?? fields)),
			);
		}
	});

	// Kills a sample that runs and checks nothing, or that nests a threshold's
	// model where the API does not read it.
	test("checks a metric where it takes a threshold", () => {
		const example = Object.fromEntries(examples);
		// The list of models is version 1's, so the body says that it is.
		expect(example.run_post.bmf_version).toBe(1);
		expect(example.proj_report_post.bmf_version).toBe(1);
		expect(example.project_patch).toEqual({ name: "My name" });
		expect(example.run_post.thresholds.models).toEqual([
			{
				measure: "latency",
				metric: "value",
				model: { test: "percentage", max_sample_size: 1, upper_boundary: 0.2 },
			},
		]);
		expect(example.proj_threshold_post).toEqual({
			branch: "main",
			measure: "latency",
			metric: "value",
			max_sample_size: 1,
			test: "percentage",
			testbed: "ubuntu-latest",
			upper_boundary: 0.2,
		});
	});

	// Kills an upload whose declared size is not that of the bytes its digest is of.
	test("uploads the file that its digest is of", () => {
		const example = Object.fromEntries(examples);
		const { size } = example.proj_artifact_upload_post;
		const file = "test";
		expect(size).toBe(file.length);
		expect(example.proj_artifact_upload_put.digest).toBe(
			`sha256:${createHash("sha256").update(file).digest("hex")}`,
		);
	});

	// Kills a sample with a name that holds a space where the server takes none.
	test("names a branch as the server takes it", () => {
		const example = Object.fromEntries(examples);
		expect(example.proj_branch_post).toEqual({ name: "my-branch" });
		expect(example.proj_branch_patch).toEqual({ name: "my-branch" });
		expect(example.proj_benchmark_post).toEqual({ name: "My name" });
	});
});

describe("a response", () => {
	// Kills an operation that does not say what it answers.
	test("has a status, and a body unless the status says it has none", () => {
		for (const operation of operations) {
			const spec = openapiOperation(operation);
			const { status, content } = responseOf(spec);
			const id = operation.operation_id;
			expect(status, id).toBeGreaterThanOrEqual(200);
			expect(status, id).toBeLessThan(300);
			expect(content === undefined, id).toBe(status === 204);
		}
		// A file's response is declared as `default`, with no status of its own.
		expect(responseOf(specOf("proj_artifact_get")).status).toBe(200);
	});

	// Kills fields and an example that come from different schemas.
	test("shows each of its fields in its example", () => {
		const spec = specOf("proj_alert_get");
		const example = JSON.parse(responseExample(spec) ?? "null");
		expect(Object.keys(example)).toEqual(
			responseShape(spec).fields.map(({ name }) => name),
		);
		expect(example.status).toBe("active");
		expect(example.benchmark.archived).toBeNull();
		expect(example.benchmark.slug).toBe("my-slug");
		const [first] = JSON.parse(
			responseExample(specOf("proj_alerts_get")) ?? "[]",
		);
		expect(Object.keys(first)).toEqual(Object.keys(example));
	});

	// Kills a changepoint model with a test that the server refuses in it.
	test("shows the changepoint test in a changepoint model", () => {
		const threshold = JSON.parse(
			responseExample(specOf("proj_threshold_get")) ?? "null",
		);
		expect(threshold.changepoint_model.test).toBe("changepoint");
		expect(threshold.model.test).toBe("percentage");
	});

	// Kills an example that stops above the values a caller wants, and one that
	// expands a schema inside itself without end.
	test("shows an object's fields at any depth, and ends", () => {
		for (const operation of operations) {
			const id = operation.operation_id;
			const example = responseExample(openapiOperation(operation)) ?? "";
			expect(example.length, id).toBeLessThan(16_000);
			if (id !== "server_spec_get") {
				expect(example, id).not.toContain("{}");
			}
		}
		const [result] = JSON.parse(
			responseExample(specOf("proj_perf_get")) ?? "null",
		).results;
		expect(result.metrics[0].metrics.value.value).toBe(1);
	});
});
