import { Language } from "../../../i18n/ui";
import { type Hit, hitsMarkdown, MAX_QUERY, SearchIndex } from "./search";
import { hitOrigin, readIndex } from "./searchRuntime";

type Reader = (lang: Language) => Promise<string | undefined>;

const indexes = new Map<Language, Promise<SearchIndex>>();

/**
 * A locale's index, parsed from the static file the build wrote beside the
 * pages when it is first searched, and held from then on: each is 5 to 10 MB
 * of heap, and up to 30 MB while it is read, so every locale's fits a Worker's
 * 128 MB as long as the Worker itself stays small (`built/worker.built.ts`). A
 * file that is missing or does not parse fails the same way on every search
 * until the server restarts, without reading it again.
 */
export const indexFor = (
	lang: Language,
	read: Reader = readIndex,
	held: Map<Language, Promise<SearchIndex>> = indexes,
) => {
	let index = held.get(lang);
	if (!index) {
		index = read(lang).then((json) => {
			if (json === undefined) {
				throw new Error(`this build has no search index for ${lang}`);
			}
			return new SearchIndex(JSON.parse(json), lang);
		});
		index.catch((error: unknown) =>
			console.error(`Search in ${lang} is unavailable:`, error),
		);
		held.set(lang, index);
	}
	return index;
};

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
 * `path`, `title`, `heading`, `section`, `score`, `snippet`, and `markdown`.
 * Each URL is absolute on Bencher Cloud, on the request's own origin, and
 * root-relative on a self-hosted server (`searchRuntime*.ts`). A locale whose
 * index is missing or broken answers 503.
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
