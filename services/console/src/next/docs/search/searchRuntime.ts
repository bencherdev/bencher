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

/**
 * A locale's index on Node: the server build's folder is found up from this
 * module's own file, and the index is read from the client build beside it.
 * Undefined where no build wrote one.
 */
export const readIndex = async (
	lang: string,
	from: string = fileURLToPath(import.meta.url),
	layout = typeof __BENCHER_SEARCH__ === "undefined"
		? undefined
		: __BENCHER_SEARCH__,
): Promise<string | undefined> => {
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
	try {
		return await readFile(
			join(resolve(dir, layout.client), layout.dir, `${lang}.json`),
			"utf8",
		);
	} catch {
		return undefined;
	}
};
