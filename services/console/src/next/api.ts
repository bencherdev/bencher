import { askInSession } from "./reader";
import { MAX_URL_LENGTH, URI_TOO_LONG } from "./url";

/** Where the browser reaches the API: the console's own origin, which relays it. */
export const API_PATH = "/api";

/** Why a request failed, which decides whether to retry or send the reader to sign in. */
export type ApiErrorKind =
	| "unauthorized"
	| "forbidden"
	| "not_found"
	| "client"
	| "server"
	| "network";

export class ApiError extends Error {
	readonly status: number | undefined;
	readonly kind: ApiErrorKind;

	constructor(status: number | undefined, kind: ApiErrorKind, message: string) {
		super(message);
		this.name = "ApiError";
		this.status = status;
		this.kind = kind;
	}
}

interface ApiResponse<T> {
	data: T;
	headers: Headers;
}

export type Method = "POST" | "PUT" | "PATCH" | "DELETE";

export interface Api {
	/** Its answer read as JSON, or by `read`. */
	get<T>(
		path: string,
		signal?: AbortSignal,
		read?: (response: Response) => Promise<T>,
	): Promise<ApiResponse<T>>;
	/**
	 * A change, with its body as JSON; an empty answer resolves to `undefined`.
	 * With `keepalive` it outlives the page, and its body has to be small.
	 */
	send<T>(
		method: Method,
		path: string,
		body?: unknown,
		options?: { keepalive: boolean },
	): Promise<ApiResponse<T>>;
}

export const createApi = ({
	fetch = globalThis.fetch.bind(globalThis),
	onUnauthorized,
	signInAgain,
}: {
	fetch?: typeof globalThis.fetch;
	/** The session ended: the API refused a read or a change with a 401, twice. */
	onUnauthorized: () => void;
	/**
	 * A change needs a fresh sign-in: asks the reader to sign in again, and
	 * whether they did, so the change goes again, once.
	 */
	signInAgain?: () => Promise<boolean>;
}): Api => {
	const request = async <T>(
		path: string,
		init: {
			method?: Method;
			body?: unknown;
			signal?: AbortSignal | undefined;
			read?: ((response: Response) => Promise<T>) | undefined;
			keepalive?: boolean;
		},
		asked = false,
	): Promise<ApiResponse<T>> => {
		const target = `${API_PATH}${path}`;
		// A request past what every hop passes on would be refused, so it is never sent.
		if (target.length > MAX_URL_LENGTH) {
			throw new ApiError(URI_TOO_LONG, "client", "URI Too Long");
		}
		const headers: Record<string, string> = {};
		if (init.body !== undefined) {
			headers["Content-Type"] = "application/json";
		}
		let response: Response;
		try {
			response = await askInSession(() =>
				fetch(target, {
					...(init.method ? { method: init.method } : {}),
					headers,
					...(init.body === undefined
						? {}
						: { body: JSON.stringify(init.body) }),
					signal: init.signal ?? null,
					keepalive: init.keepalive ?? false,
				}),
			);
		} catch (error) {
			if (error instanceof DOMException && error.name === "AbortError") {
				throw error;
			}
			throw new ApiError(undefined, "network", String(error));
		}
		if (!response.ok) {
			const body = await response.text().catch(() => "");
			const kind = kindOf(response.status);
			if (kind === "unauthorized") {
				onUnauthorized();
			} else if (
				kind === "forbidden" &&
				init.method &&
				!asked &&
				signInAgain &&
				needsFreshSignIn(body) &&
				(await signInAgain())
			) {
				return request<T>(path, init, true);
			}
			throw new ApiError(response.status, kind, body);
		}
		return {
			data: await (init.read ?? json<T>)(response),
			headers: response.headers,
		};
	};
	return {
		get: (path, signal, read) => request(path, { signal, read }),
		send: (method, path, body, options) =>
			request(path, { method, body, ...options }),
	};
};

/** The most bytes of a search that the API takes, as many as the longest name in any list. */
const SEARCH_MAX_BYTES = 1024;

/**
 * Asks for the rows whose name, slug, or UUID holds `text`, or for every row when it is empty.
 * A longer text than the API takes is cut to the whole characters that fit.
 */
export const addSearch = (params: URLSearchParams, text: string) => {
	if (text) {
		const bytes = new Uint8Array(SEARCH_MAX_BYTES);
		const fits = new TextEncoder().encodeInto(text, bytes).read;
		params.set("search", text.slice(0, fits));
	}
};

const json = async <T>(response: Response) => {
	const text = await response.text();
	return (text ? JSON.parse(text) : undefined) as T;
};

/** Whether the API refused a change for a sign-in more than 10 minutes old. */
const needsFreshSignIn = (body: string) => {
	try {
		return JSON.parse(body)?.error_code === "fresh_sign_in";
	} catch {
		return false;
	}
};

const kindOf = (status: number): ApiErrorKind => {
	switch (status) {
		case 401:
			return "unauthorized";
		case 403:
			return "forbidden";
		case 404:
			return "not_found";
		default:
			return status >= 500 ? "server" : "client";
	}
};
