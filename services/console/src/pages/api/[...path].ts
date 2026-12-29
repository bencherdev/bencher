import type { APIRoute } from "astro";
import { IS_BENCHER_CLOUD } from "astro:env/client";
import {
	BENCHER_API_URL,
	BENCHER_CLIENT_IP_HEADER,
	BENCHER_RELAY_SECRET,
	INTERNAL_API_URL,
} from "astro:env/server";
import { onceEach, relay } from "../../util/relay";

export const prerender = false;

// Cloudflare names the reader's address itself, beside its own `X-Forwarded-For`,
// and a deploy to Bencher Cloud checks for the secret.
const warn = IS_BENCHER_CLOUD
	? undefined
	: onceEach((message) => console.warn(message));

export const ALL: APIRoute = (context) =>
	relay(context, {
		internalApiUrl: INTERNAL_API_URL,
		apiUrl: BENCHER_API_URL,
		secret: BENCHER_RELAY_SECRET,
		clientIpHeader: BENCHER_CLIENT_IP_HEADER,
		warn,
	});
