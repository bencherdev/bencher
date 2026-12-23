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
