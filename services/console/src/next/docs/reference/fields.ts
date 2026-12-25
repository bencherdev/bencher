import OPENAPI from "../../../../../api/openapi.json";

/** A schema of the OpenAPI spec, or a part of one. */
export type Schema = Readonly<Record<string, unknown>>;

/** What an object holds: its fields, or, where it takes several forms, each form's own. */
export interface Shape {
	fields: Field[];
	/** The forms of a union of objects. A caller writes one, so their fields never mix. */
	forms: Form[];
}

/** One form of a union of objects. */
export interface Form {
	description?: string | undefined;
	fields: Field[];
}

/** A field of a request or a response, as the API reference draws it. */
export interface Field extends Shape {
	name: string;
	/** What it holds: `string`, `object[]`, or each type of a union. */
	types: string[];
	required: boolean;
	description?: string | undefined;
	/** The value it has when the request leaves it out. */
	fallback?: string | undefined;
	/** The values it can have, when the spec lists them. */
	oneOf: string[];
}

const SCHEMAS = (OPENAPI as { components: { schemas: Record<string, Schema> } })
	.components.schemas;

const listOf = (schema: Schema, key: "oneOf" | "anyOf" | "allOf") =>
	(schema[key] as Schema[] | undefined) ?? [];

const unique = <T>(values: readonly T[]) => [...new Set(values)];

/** A schema with its references followed, and the name of the last one. */
const resolve = (schema: Schema): { schema: Schema; name?: string } => {
	let at = schema;
	let name: string | undefined;
	for (;;) {
		const [only, ...others] = listOf(at, "allOf");
		const ref = at.$ref as string | undefined;
		if (ref) {
			name = ref.split("/").pop() ?? "";
			at = SCHEMAS[name] ?? {};
		} else if (only && others.length === 0) {
			at = only;
		} else {
			return { schema: at, ...(name === undefined ? {} : { name }) };
		}
	}
};

/**
 * The schemas that a union can be. A patch pairs each of its forms with one
 * whose name ends in `Null`, for a field that `null` clears: the same fields,
 * so it is left out.
 */
const variantsOf = (schema: Schema): Schema[] => {
	const variants = [...listOf(schema, "oneOf"), ...listOf(schema, "anyOf")];
	const kept = variants.filter(
		(variant) => !resolve(variant).name?.endsWith("Null"),
	);
	return kept.length > 0 ? kept : variants;
};

/** A schema that `null` alone fits, which the spec writes as a text with 1 value. */
const isNull = (schema: Schema) => {
	const [value, ...others] = (schema.enum as unknown[] | undefined) ?? [];
	return value === null && others.length === 0;
};

const typesOf = (part: Schema): string[] => {
	const { schema } = resolve(part);
	const variants = variantsOf(schema);
	if (variants.length > 0) {
		return unique(variants.flatMap(typesOf));
	}
	if (schema.type === "array") {
		const items = schema.items ? typesOf(schema.items as Schema) : [];
		return [items.length > 1 ? `(${items.join(" | ")})[]` : `${items}[]`];
	}
	if (isNull(schema)) {
		return ["null"];
	}
	return [typeof schema.type === "string" ? schema.type : "object"];
};

const valuesOf = (part: Schema): string[] => {
	const { schema } = resolve(part);
	const variants = variantsOf(schema);
	if (variants.length > 0) {
		const values = variants.map(valuesOf);
		// A union with an open side, such as a slug or a UUID, has no list of values.
		return values.every((each) => each.length > 0) ? unique(values.flat()) : [];
	}
	if (isNull(schema)) {
		return [];
	}
	return schema.type === "array"
		? valuesOf((schema.items ?? {}) as Schema)
		: ((schema.enum as unknown[] | undefined) ?? []).map(String);
};

const NOTHING: Shape = { fields: [], forms: [] };

/**
 * What the object that a schema describes holds, or each object of its list or
 * its map, `depth` levels of it. A schema inside itself ends there.
 */
export const shapeOf = (
	part: Schema | undefined,
	depth: number,
	nullable = false,
	seen: readonly string[] = [],
): Shape => {
	const { schema, name } = resolve(part ?? {});
	if (depth === 0 || (name !== undefined && seen.includes(name))) {
		return NOTHING;
	}
	const inside = name === undefined ? seen : [...seen, name];
	const into = (each: unknown) =>
		shapeOf(each as Schema, depth, nullable, inside);
	const variants = variantsOf(schema);
	if (variants.length > 0) {
		const forms = variants
			.map((variant) => ({
				description: (variant.description ??
					resolve(variant).schema.description) as string | undefined,
				fields: into(variant).fields,
			}))
			.filter((form) => form.fields.length > 0);
		const [only, ...others] = forms;
		return only && others.length === 0
			? { fields: only.fields, forms: [] }
			: { fields: [], forms };
	}
	if (schema.type === "array") {
		return into(schema.items);
	}
	if (schema.additionalProperties instanceof Object) {
		return into(schema.additionalProperties);
	}
	const required = (schema.required as string[] | undefined) ?? [];
	const fields = Object.entries(
		(schema.properties as Record<string, Schema> | undefined) ?? {},
	).map(([key, property]) => ({
		name: key,
		types: [
			...typesOf(property),
			...(nullable && property.nullable === true ? ["null"] : []),
		],
		required: required.includes(key),
		description: property.description as string | undefined,
		fallback:
			property.default === undefined || property.default instanceof Object
				? undefined
				: String(property.default),
		oneOf: valuesOf(property),
		...shapeOf(property, depth - 1, nullable, inside),
	}));
	return { fields, forms: [] };
};

/** Every field of a shape, in each of its forms, and each field inside those. */
export const everyField = ({ fields, forms }: Shape): Field[] =>
	[...fields, ...forms.flatMap((form) => form.fields)].flatMap((field) => [
		field,
		...everyField(field),
	]);

/** The fields of an operation's parameters, in its path or its query. */
export const parameterFields = (
	operation: Schema | undefined,
	where: "path" | "query",
): Field[] =>
	((operation?.parameters as Schema[] | undefined) ?? [])
		.filter((parameter) => parameter.in === where)
		.map((parameter) => {
			const schema = (parameter.schema ?? {}) as Schema;
			const oneOf = valuesOf(schema);
			return {
				name: String(parameter.name),
				types: typesOf(schema),
				required: parameter.required === true,
				description: parameter.description as string | undefined,
				// A list that sorts one way alone sorts that way when none is asked for.
				fallback:
					parameter.name === "sort" && oneOf.length === 1
						? oneOf[0]
						: undefined,
				oneOf,
				...NOTHING,
			};
		});

const EXAMPLES: Readonly<Record<string, string>> = {
	"date-time": "2026-12-22T12:00:00Z",
	uuid: "3fa85f64-5717-4562-b3fc-2c963f66afa6",
	uri: "https://example.com",
};

/** What a field holds until something happens to it, which most have not seen. */
const NOT_YET = /^(?:archived|replaced|revoked)$/;

/** A text field's example by its schema, where its name alone gives one that the server refuses. */
const BY_SCHEMA: Readonly<Record<string, string>> = { BranchName: "my-branch" };

/** A text field's example by its name, or by its schema's, else its type. */
const NAMED: readonly (readonly [RegExp, string])[] = [
	[/slug/i, "my-slug"],
	[/^project$/, "my-project"],
	[/^branch$/, "main"],
	[/^testbed$/, "ubuntu-latest"],
	[/^measure$/, "latency"],
	[/^metric$/, "value"],
	[/^test$/, "percentage"],
	[/^size$/, "64"],
	[/^path$/, "results.json"],
	[/^domain$/, "example.com"],
	[/^results$/, '{"my_benchmark":[{"measures":{"latency":{"value":88.0}}}]}'],
	[/email/i, "user@example.com"],
	[/url$/i, "https://example.com"],
	[
		/digest/i,
		"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
	],
	[/hash/i, "ec5a1a8b2f0c4d3e9b7a6c5d4e3f2a1b0c9d8e7f"],
	[/name|title/i, "My name"],
	[/units/i, "nanoseconds (ns)"],
];

/** A number field's example by its name, else 1. */
const NUMBERS: Readonly<Record<string, number>> = {
	// The printed digest is that of `test`, 4 bytes.
	size: 4,
	// The samples name a shared runner, or no machine: see `recommendedBoundary`.
	upper_boundary: 0.2,
	window: 2_592_000,
};

/** The key a map's example has: what the map's own name maps. */
const MAP_KEYS: Readonly<Record<string, string>> = {
	parameters: "size",
	metrics: "value",
};

/** The optional fields a request's example holds: without them it runs, and checks nothing. */
const USEFUL = new Set([
	"project",
	"branch",
	"testbed",
	"thresholds",
	"models",
	"metric",
	"test",
	"max_sample_size",
	"upper_boundary",
]);
/** What a request that requires nothing changes in its example: the first of these it takes. */
const CHANGED = ["name", "title", "status", "role", "archived"];

/** The fields that an example of an object holds. */
type Pick = (names: readonly string[], required: readonly string[]) => string[];

const every: Pick = (names) => [...names];

/** A request's example: what is required, and what makes it useful. */
export const asked: Pick = (names, required) => {
	const held = names.filter(
		(name) =>
			required.includes(name) ||
			USEFUL.has(name) ||
			// The results say how to read them, whatever the project's version is.
			(name === "bmf_version" && names.includes("results")),
	);
	return held.length > 0
		? held
		: CHANGED.filter((name) => names.includes(name)).slice(0, 1);
};

/** An example of what a schema describes. A schema inside itself ends there. */
export const exampleOf = (
	part: Schema | undefined,
	pick: Pick = every,
	key = "",
	seen: readonly string[] = [],
): unknown => {
	const { schema, name } = resolve(part ?? {});
	const inside = name === undefined ? seen : [...seen, name];
	const variants = variantsOf(schema);
	const variant =
		variants.find((each) => resolve(each).schema.type === "array") ??
		variants[0];
	if (variant) {
		return exampleOf(variant, pick, key || name, inside);
	}
	const named =
		BY_SCHEMA[name ?? ""] ??
		[key, name ?? ""].flatMap(
			(of) => NAMED.find(([pattern]) => pattern.test(of))?.[1] ?? [],
		)[0];
	const values = (schema.enum as unknown[] | undefined) ?? [];
	if (values.length > 0) {
		return values.find((value) => value === named) ?? values[0];
	}
	const over = name !== undefined && seen.includes(name);
	switch (schema.type) {
		case "array":
			return over ? [] : [exampleOf(schema.items as Schema, pick, key, inside)];
		case "integer":
		case "number":
			return NUMBERS[key] ?? 1;
		case "boolean":
			return true;
		case "string":
			return EXAMPLES[String(schema.format)] ?? named ?? "string";
		default: {
			if (over) {
				return {};
			}
			if (key !== "" && schema.type === undefined) {
				// The spec says nothing of it: it can hold any JSON.
				return null;
			}
			const each = schema.additionalProperties;
			if (each instanceof Object) {
				const of = MAP_KEYS[key] ?? "key";
				return { [of]: exampleOf(each as Schema, pick, of, inside) };
			}
			const properties =
				(schema.properties as Record<string, Schema> | undefined) ?? {};
			const required = (schema.required as string[] | undefined) ?? [];
			return Object.fromEntries(
				pick(Object.keys(properties), required).map((field) => {
					const property = properties[field] ?? {};
					if (key === "changepoint_model" && field === "test") {
						// The one test that a changepoint model takes.
						return [field, "changepoint"];
					}
					return [
						field,
						pick === every && property.nullable === true && NOT_YET.test(field)
							? null
							: exampleOf(property, pick, field, inside),
					];
				}),
			);
		}
	}
};
