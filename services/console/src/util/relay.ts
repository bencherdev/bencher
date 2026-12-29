import { isIP } from "node:net";
import { API_PATH } from "../next/api";

export interface RelayConfig {
	/** The API as the console's server reaches it; wins over `apiUrl`. */
	internalApiUrl: string | undefined;
	/** The API's public URL. */
	apiUrl: string;
	/** Shared with the API, which then trusts the client address the relay sends. */
	secret: string | undefined;
	/** The header in which the operator's own proxy names the reader's address. */
	clientIpHeader: string | undefined;
	/** Tells the operator of a self-hosted console what it lacks to know its readers apart. */
	warn?: ((message: string) => void) | undefined;
	fetch?: typeof globalThis.fetch;
}

/** The browser's request, as the adapter hands it over. */
interface Relayed {
	request: Request;
	/** The reader's address: `CF-Connecting-IP` on the Worker, the socket's peer on Node. */
	readonly clientAddress: string;
}

const RELAY_SECRET = "Bencher-Relay-Secret";
const RELAY_CLIENT_IP = "Bencher-Client-IP";
const NO_SECRET =
	"BENCHER_RELAY_SECRET is not set, so the API server cannot tell the addresses of the Console's readers apart. Set it to the value of the API server's `security.relay_secret`.";
const UNNAMED_PROXY =
	"A request has an X-Forwarded-For header, and BENCHER_CLIENT_IP_HEADER is not set. Behind a proxy, the Console then relays the address of the proxy as every reader's. Set it to the header that the proxy overwrites with the reader's address.";
/** The API's paths the relay serves, so its other paths never answer on the console's origin. */
const RELAYED = "/v0/";

const FORWARDED = [
	"accept",
	"content-type",
	"cookie",
	"origin",
	"sec-fetch-dest",
	"sec-fetch-mode",
	"sec-fetch-site",
	"user-agent",
];

// https://www.rfc-editor.org/rfc/rfc9110#section-7.6.1
const HOP_BY_HOP = [
	"connection",
	"keep-alive",
	"proxy-authenticate",
	"proxy-authorization",
	"proxy-connection",
	"te",
	"trailer",
	"transfer-encoding",
	"upgrade",
];

/** Sends the browser's request for one of the API's `/v0/` paths on to the API, and the API's answer back. */
export const relay = async (
	relayed: Relayed,
	{
		internalApiUrl,
		apiUrl,
		secret,
		clientIpHeader,
		warn,
		fetch = globalThis.fetch.bind(globalThis),
	}: RelayConfig,
): Promise<Response> => {
	const { request } = relayed;
	const from = new URL(request.url);
	const path = from.pathname.slice(API_PATH.length);
	if (!path.startsWith(RELAYED)) {
		return consoleAnswer(404, "Not found");
	}
	const headers = new Headers();
	for (const name of FORWARDED) {
		const value = request.headers.get(name);
		if (value !== null) {
			headers.set(name, value);
		}
	}
	if (secret) {
		headers.set(RELAY_SECRET, secret);
		const address = clientIpHeader
			? namedAddress(request.headers, clientIpHeader)
			: clientAddress(relayed);
		if (address) {
			headers.set(RELAY_CLIENT_IP, address);
		}
		if (!clientIpHeader && request.headers.has("x-forwarded-for")) {
			warn?.(UNNAMED_PROXY);
		}
	} else {
		warn?.(NO_SECRET);
	}

	const init: RequestInit & { duplex: "half" } = {
		method: request.method,
		headers,
		body: request.body,
		redirect: "manual",
		cache: "no-store",
		signal: request.signal,
		duplex: "half",
	};
	let response: Response;
	try {
		response = await fetch(
			upstream(path, from.search, internalApiUrl || apiUrl),
			init,
		);
	} catch (error) {
		if (!request.signal.aborted) {
			console.error("The API did not answer the relay", error);
		}
		return consoleAnswer(502, "The API did not answer");
	}

	const answer = new Headers();
	const hop = hopByHop(response.headers);
	for (const [name, value] of response.headers) {
		if (!hop.has(name)) {
			answer.append(name, value);
		}
	}
	// Fetch has already inflated the body.
	if (answer.has("content-encoding")) {
		answer.delete("content-encoding");
		answer.delete("content-length");
	}
	if (!answer.has("cache-control")) {
		answer.set("cache-control", "no-store");
	}
	return new Response(response.body, {
		status: response.status,
		statusText: response.statusText,
		headers: answer,
	});
};

/** Where `path` goes on the API, under any path the API's URL has. */
const upstream = (path: string, search: string, apiUrl: string) => {
	const url = new URL(apiUrl);
	url.pathname = `${url.pathname.replace(/\/$/, "")}${path}`;
	url.search = search;
	return url;
};

/** The console's own answer, which the API never saw. */
const consoleAnswer = (status: number, message: string) =>
	new Response(JSON.stringify({ message }), {
		status,
		headers: {
			"cache-control": "no-store",
			"content-type": "application/json",
		},
	});

const clientAddress = (relayed: Relayed) => {
	try {
		return relayed.clientAddress;
	} catch {
		return undefined;
	}
};

/**
 * The reader's address in the header `name`, which the operator's proxy sets.
 * Only the last entry of a list is the proxy's own: a client can write the
 * earlier ones. None when that is no address, as the address that connects is
 * the proxy's.
 */
const namedAddress = (headers: Headers, name: string) => {
	try {
		const last = headers.get(name)?.split(",").at(-1)?.trim() ?? "";
		return isIP(last) ? last : undefined;
	} catch {
		// `name` is no header's name.
		return undefined;
	}
};

/** `tell`, for the first time that it is given each message. */
export const onceEach = (tell: (message: string) => void) => {
	const told = new Set<string>();
	return (message: string) => {
		if (!told.has(message)) {
			told.add(message);
			tell(message);
		}
	};
};

/** The headers of one hop alone: the standard ones, and any `Connection` names. */
const hopByHop = (headers: Headers) =>
	new Set([
		...HOP_BY_HOP,
		...(headers.get("connection") ?? "")
			.split(",")
			.map((name) => name.trim().toLowerCase())
			.filter(Boolean),
	]);
