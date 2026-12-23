import openapi from "../../../../public/download/openapi.json";

export enum MethodKind {
	Get = "get",
	Post = "post",
	Put = "put",
	Patch = "patch",
	Delete = "delete",
}

export class Method {
	constructor(public method: MethodKind) {}

	public name() {
		return this.method.toUpperCase();
	}

	/** The design system's token tone for the method's badge. */
	public tone() {
		switch (this.method) {
			case MethodKind.Get:
				return "blue";
			case MethodKind.Post:
				return "green";
			case MethodKind.Put:
				return "purple";
			case MethodKind.Patch:
				return "yellow";
			case MethodKind.Delete:
				return "red";
		}
	}
}

export enum HeadersKind {
	Pub = "pub",
	Auth = "auth",
	Svg = "svg",
}

export const getSchema = (schema) => getRef(parseSchemaRef(schema));

export const parseSchemaRef = (schema) => schema?.$ref?.split("/")?.pop();

export const getRef = (ref) => openapi?.components?.schemas?.[ref];

export const getSchemaRecursive = (schema) => {
	const ref = getSchema(schema);
	if (parseSchemaRef(ref)) {
		return getSchemaRecursive(ref);
	}
	return ref;
};
