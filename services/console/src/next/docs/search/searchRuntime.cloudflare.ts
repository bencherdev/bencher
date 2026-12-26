import { env, waitUntil } from "cloudflare:workers";

declare const __BENCHER_SEARCH__: { dir: string };

// The search on Bencher Cloud's Worker (`searchRuntime.ts` is Node's).

/** Where each hit's URL starts: the request's own origin, which Cloudflare sets. */
export const hitOrigin = (url: URL) => url.origin;

/**
 * A locale's index on Bencher Cloud's Worker, from its static assets. Undefined
 * where the build wrote none. The read goes on when its own request ends, since
 * other searches share it.
 */
export const readIndex = (lang: string): Promise<string | undefined> => {
	const read = readAsset(lang);
	waitUntil(read);
	return read;
};

const readAsset = async (lang: string): Promise<string | undefined> => {
	const { ASSETS } = env as { ASSETS: { fetch: typeof fetch } };
	const response = await ASSETS.fetch(
		new URL(
			`/${__BENCHER_SEARCH__.dir}/${lang}.json`,
			"https://assets.invalid",
		),
	);
	return response.ok ? await response.text() : undefined;
};
