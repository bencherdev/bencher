import { readFile } from "node:fs/promises";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Where the build writes the index beside the pages (`build/search.mjs`): the
 * server build's folder, the client build's path from it, and the index's
 * path in the client build. Undefined outside a build, as on a dev server.
 */
declare const __BENCHER_SEARCH__:
	| { server: string; client: string; dir: string }
	| undefined;

// The search on Node, as a self-hosted server runs it
// (`searchRuntime.cloudflare.ts` is Bencher Cloud's Worker's).

/**
 * Where each hit's URL starts: nowhere, so the URLs are root-relative, since a
 * self-hosted server cannot know the address its readers use without trusting
 * a header they send.
 */
export const hitOrigin = (_url: URL) => "";

const LAYOUT =
	typeof __BENCHER_SEARCH__ === "undefined" ? undefined : __BENCHER_SEARCH__;

/**
 * The client build on Node, beside the server build, whose folder is found up
 * from this module's own file. Undefined outside a build.
 */
export const clientDir = (
	from: string = fileURLToPath(import.meta.url),
	layout = LAYOUT,
): string | undefined => {
	if (!layout) {
		return undefined;
	}
	let dir = dirname(from);
	while (basename(dir) !== layout.server) {
		const up = dirname(dir);
		if (up === dir) {
			return undefined;
		}
		dir = up;
	}
	return resolve(dir, layout.client);
};

/** A locale's index on Node, from the client build. Undefined where no build wrote one. */
export const readIndex = async (
	lang: string,
	from?: string,
	layout = LAYOUT,
): Promise<string | undefined> => {
	const client = clientDir(from, layout);
	if (!(client && layout)) {
		return undefined;
	}
	try {
		return await readFile(join(client, layout.dir, `${lang}.json`), "utf8");
	} catch {
		return undefined;
	}
};
