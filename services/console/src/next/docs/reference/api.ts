import GROUPS from "../../../../../api/groups.json";
import OPENAPI from "../../../../../api/openapi.json";
import { type Language, defaultLang } from "../../../i18n/ui";
import { langPath } from "../../../i18n/utils";
import {
	type Schema,
	type Shape,
	asked,
	everyField,
	exampleOf,
	parameterFields,
	shapeOf,
} from "./fields";
import OPERATIONS from "./operations.json";

/** An operation as the API reference's groups list it. */
export interface ApiOperation {
	operation_id: string;
	method: string;
	path: string;
	summary: string | null;
}

/** A group of operations: the resource last in their paths. */
export interface ApiGroup {
	tag: string;
	title: string;
	operations: ApiOperation[];
}

/** What a page shows beside an operation that the OpenAPI spec does not hold. */
export interface OperationExtra {
	/**
	 * Who may call it: anyone, for what is public; an API key; or a signed in
	 * browser session alone, which the API key and the CLI cannot be.
	 */
	auth: "pub" | "key" | "session";
	/** The Bencher CLI command, as `alert list PROJECT`, or none. */
	cli: string | null;
	/** The Bencher MCP tool, or none. */
	mcp: string | null;
}

/** The registry's page, written by hand: its routes are not in the OpenAPI spec. */
export const REGISTRY = "registry";

export const apiGroups = (): ApiGroup[] => GROUPS.groups as ApiGroup[];

export const operationExtra = (
	operationId: string,
): OperationExtra | undefined =>
	(OPERATIONS as Readonly<Record<string, OperationExtra>>)[operationId];

/** The API reference's own path, in a locale. */
export const apiHref = (lang: Language = defaultLang) =>
	`/${langPath(lang)}docs/api/`;

/** A group's page, in a locale. */
export const groupHref = (tag: string, lang: Language = defaultLang) =>
	`${apiHref(lang)}${tag}/`;

/** An operation's anchor on its group's page. */
export const operationAnchor = (
	operation: Pick<ApiOperation, "operation_id">,
) => operation.operation_id.replaceAll("_", "-");

/** The OpenAPI spec's operation at a method and path. */
export const openapiOperation = (
	operation: Pick<ApiOperation, "method" | "path">,
): Schema | undefined =>
	(OPENAPI.paths as Record<string, Record<string, Schema>>)[operation.path]?.[
		operation.method.toLowerCase()
	];

/** What a request or a response holds: its content type and its schema. */
export interface Content {
	type: string;
	schema?: Schema | undefined;
}

const contentOf = (part: unknown): Content | undefined => {
	const [first] = Object.entries(
		((part as Schema | undefined)?.content as
			| Record<string, { schema?: Schema }>
			| undefined) ?? {},
	);
	return first ? { type: first[0], schema: first[1].schema } : undefined;
};

/** The body an operation takes, or none. */
export const requestContent = (operation: Schema | undefined) =>
	contentOf(operation?.requestBody);

/** What an operation answers when it succeeds: its status, and its body if it has one. */
export const responseOf = (operation: Schema | undefined) => {
	const responses = (operation?.responses ?? {}) as Record<string, Schema>;
	// A route that answers with a file declares its response as `default`.
	const [status] = Object.keys(responses).filter((code) => /^2/.test(code));
	return {
		status: Number(status ?? 200),
		content: contentOf(responses[status ?? "default"]),
	};
};

const JSON_TYPE = "application/json";
/** A request's fields nest as deep as a caller must write them. */
const REQUEST_DEPTH = 4;
/** A response shows its own fields, and one level inside each; its example shows all. */
const RESPONSE_DEPTH = 2;

const NOTHING: Shape = { fields: [], forms: [] };

/** What a request's body holds; nothing for a body that is not JSON. */
export const requestShape = (operation: Schema | undefined): Shape => {
	const content = requestContent(operation);
	return content?.type === JSON_TYPE
		? shapeOf(content.schema, REQUEST_DEPTH)
		: NOTHING;
};

/** What a response's body holds; nothing for a body that is not JSON. */
export const responseShape = (operation: Schema | undefined): Shape => {
	const { content } = responseOf(operation);
	return content?.type === JSON_TYPE
		? shapeOf(content.schema, RESPONSE_DEPTH, true)
		: NOTHING;
};

/** An example of the body an operation takes, as JSON, or none. */
export const requestExample = (
	operation: Schema | undefined,
): string | undefined => {
	const content = requestContent(operation);
	return content?.type === JSON_TYPE
		? JSON.stringify(exampleOf(content.schema, asked), null, 2)
		: undefined;
};

/** An example of the body an operation answers with, as JSON, or none. */
export const responseExample = (
	operation: Schema | undefined,
): string | undefined => {
	const { content } = responseOf(operation);
	return content?.type === JSON_TYPE
		? JSON.stringify(exampleOf(content.schema), null, 2)
		: undefined;
};

/**
 * The `curl` that calls an operation on Bencher Cloud, with the API key from
 * the environment, or none for an operation that no API key can call.
 */
export const curlOf = (
	operation: Pick<ApiOperation, "method" | "path">,
	extra: Pick<OperationExtra, "auth"> | undefined,
): string | undefined => {
	if (extra?.auth === "session") {
		return undefined;
	}
	const spec = openapiOperation(operation);
	const query = parameterFields(spec, "query")
		.filter((parameter) => parameter.required)
		.map(({ name }) => `${name}={${name}}`)
		.join("&");
	const content = requestContent(spec);
	return [
		`curl --request ${operation.method.toUpperCase()}`,
		`--url "https://api.bencher.dev${operation.path}${query && `?${query}`}"`,
		...(extra?.auth === "key"
			? ['--header "Authorization: Bearer $BENCHER_API_KEY"']
			: []),
		...(content
			? [
					`--header "Content-Type: ${content.type}"`,
					content.type === JSON_TYPE
						? "--data @body.json"
						: "--data-binary @chunk",
				]
			: []),
	].join(" \\\n  ");
};

/** Every English string an API page shows from the spec, which each locale translates. */
export const apiStrings = (): Set<string> => {
	const strings = new Set<string>();
	const add = (text: unknown) => {
		if (typeof text === "string" && text.length > 0) {
			strings.add(text);
		}
	};
	const walk = (shape: Shape) => {
		for (const form of shape.forms) {
			add(form.description);
		}
		for (const field of everyField(shape)) {
			add(field.description);
			for (const form of field.forms) {
				add(form.description);
			}
		}
	};
	for (const group of apiGroups()) {
		for (const operation of group.operations) {
			const spec = openapiOperation(operation);
			add(spec?.summary);
			add(spec?.description);
			for (const shape of [
				{ fields: parameterFields(spec, "path"), forms: [] },
				{ fields: parameterFields(spec, "query"), forms: [] },
				requestShape(spec),
				responseShape(spec),
			]) {
				walk(shape);
			}
		}
	}
	return strings;
};
