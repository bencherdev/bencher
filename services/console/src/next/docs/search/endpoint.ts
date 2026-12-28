import { Language } from "../../../i18n/ui";
import { type Hit, hitsMarkdown, MAX_QUERY, SearchIndex } from "./search";
import { hitOrigin, readIndex } from "./searchRuntime";

type Reader = (lang: Language) => Promise<string | undefined>;

/** An index on its way, and when its read started. */
interface Reading {
	index: Promise<SearchIndex>;
	started: number;
}

type Held = Map<Language, SearchIndex | Reading>;

const indexes: Held = new Map();

/** The longest that searches wait for another search's read of an index, in milliseconds. */
export const READ_MS = 2_048;

/**
 * A locale's index, parsed from the static file the build wrote beside the
 * pages when it is first searched, and held from then on.
 *
 * Each is 5 to 8 MB of heap, and up to 25 MB while it is read, so every
 * locale's fits a Worker's 128 MB as long as the Worker itself stays small
 * (`built/worker.built.ts`) and the searches that arrive before it is parsed
 * share one read.
 *
 * On a Worker, a read can end with the request that started it: it then never
 * settles, or fails for the searches that share it alone. So they wait for it
 * no longer than `READ_MS`, after which one of them reads again, and whichever
 * search sees a read fail drops it, so the next one reads again.
 */
export const indexFor = async (
	lang: Language,
	read: Reader = readIndex,
	held: Held = indexes,
): Promise<SearchIndex> => {
	const found = held.get(lang);
	if (found instanceof SearchIndex) {
		return found;
	}
	const left = found ? found.started + READ_MS - Date.now() : 0;
	const reading =
		found && left > 0
			? found
			: { index: parsed(lang, read), started: Date.now() };
	held.set(lang, reading);
	try {
		const index = await (reading === found
			? Promise.race([reading.index, sleep(left)])
			: reading.index);
		if (index) {
			held.set(lang, index);
			return index;
		}
	} catch (error) {
		if (held.get(lang) === reading) {
			held.delete(lang);
			console.error(`Search in ${lang} is unavailable:`, error);
		}
		throw error;
	}
	return indexFor(lang, read, held);
};

const parsed = async (lang: Language, read: Reader) => {
	const json = await read(lang);
	if (json === undefined) {
		throw new Error(`this build has no search index for ${lang}`);
	}
	return new SearchIndex(JSON.parse(json), lang);
};

const sleep = (ms: number) =>
	new Promise<undefined>((resolve) => setTimeout(resolve, ms));

const MAX_LIMIT = 20;
const DEFAULT_LIMIT = 8;

export interface Searched {
	status: number;
	headers: Record<string, string>;
	body: string;
}

/**
 * The search endpoint, `/.well-known/search?q=`: the best sections of one
 * locale's docs and learn posts (`lang`, English by default), narrowed to one
 * section with `section`, as Markdown with each URL and score, or as JSON for
 * a client that accepts it: `{ query, lang, hits }`, each hit with its `url`,
 * `path`, `title`, `heading`, `section`, `score`, `snippet`, `markdown`, and
 * `missing`, the query's words it does not hold. Each URL is absolute on
 * Bencher Cloud, on the request's own origin, and root-relative on a
 * self-hosted server (`searchRuntime*.ts`). A locale whose index is missing or
 * broken answers 503.
 */
export const search = async (
	url: URL,
	accept: string | null,
	index: (lang: Language) => Promise<SearchIndex> = indexFor,
	origin: string = hitOrigin(url),
): Promise<Searched> => {
	const json = /\bapplication\/json\b/.test(accept ?? "");
	const query = (url.searchParams.get("q") ?? "").slice(0, MAX_QUERY).trim();
	const headers = {
		"Content-Type": json
			? "application/json; charset=utf-8"
			: "text/markdown; charset=utf-8",
		"Cache-Control": "public, max-age=300",
		Vary: "Accept",
	};
	if (!query) {
		return {
			status: 400,
			headers,
			body: json
				? JSON.stringify({ error: "Search with ?q=" })
				: "# Search\n\nSearch with `?q=`, for example `/.well-known/search?q=threshold`. Each hit's URL is absolute on Bencher Cloud and root-relative on a self-hosted server.\n",
		};
	}
	const asked = url.searchParams.get("lang");
	const lang =
		Object.values(Language).find((each) => each === asked) ?? Language.en;
	const limit = Math.min(
		MAX_LIMIT,
		Math.max(1, Number(url.searchParams.get("limit")) || DEFAULT_LIMIT),
	);
	let searched: SearchIndex;
	try {
		searched = await index(lang);
	} catch {
		const error = `Search in ${lang} is unavailable: this server's build has no usable index for it.`;
		return {
			status: 503,
			headers: { ...headers, "Cache-Control": "no-store" },
			body: json ? JSON.stringify({ error }) : `# Search\n\n${error}\n`,
		};
	}
	const hits: Hit[] = searched.search(query, {
		section: url.searchParams.get("section") ?? undefined,
		limit,
	});
	return {
		status: 200,
		headers,
		body: json
			? JSON.stringify({
					query,
					lang,
					hits: hits.map((hit) => ({ ...hit, url: `${origin}${hit.path}` })),
				})
			: hitsMarkdown(query, hits, origin),
	};
};
