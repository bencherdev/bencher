import {
	type BuiltIndex,
	KINDS,
	plain,
	type Section,
	tokenize,
	UNSPACED,
	WORD,
} from "./terms.mjs";

export type { BuiltIndex, Section };

export interface Hit {
	/** The section's path, with its heading's id. */
	path: string;
	title: string;
	heading?: string | undefined;
	section: string;
	/** From 0 to 1: the best section scores 1. */
	score: number;
	markdown: string;
	/** A line of the section's text around the first term it matched. */
	snippet: string;
}

/** The most of a query a search reads: its first characters, and its first distinct words. */
export const MAX_QUERY = 256;
const MAX_WORDS = 16;
/** The most terms the query's last word stands for by its start, the most common first. */
const MAX_STARTS = 24;

const K1 = 1.2;
// A term the query's last word only starts, as a reader types it.
const PREFIX_WEIGHT = 0.7;
// A learn post answers a query after the docs page that answers it as well,
// and an API operation after the docs page that explains what it acts on.
const SECTION_WEIGHTS: Readonly<Record<string, number>> = {
	learn: 0.5,
	api: 0.8,
};

/**
 * The generated reference pages, whose titles name a command or a code: a
 * page that explains the same words ranks over them.
 */
const PAGE_WEIGHTS: readonly (readonly [RegExp, number])[] = [
	[/\/docs\/reference\/(?:cli|errors)\//, 0.5],
	// Its name is also Rust's Criterion's, which more readers mean.
	[/\/docs\/harnesses\/haskell\/criterion\//, 0.9],
];

/** A command's own page, above the sections of its flags. */
const COMMAND = /\/docs\/reference\/cli\/[^#]+$/;

/** A text's words as typed, with no stem, since `threshold` is a command and `thresholds` is not. */
const asTyped = (text: string) =>
	` ${(text.normalize("NFKC").toLowerCase().match(WORD) ?? []).join(" ")} `;

/** What a page gains where the query names it, so it wins a near tie with a section that only mentions the word. */
const NAMED_WEIGHT = 1.1;

/**
 * Whether the query is a page's title as typed, or starts one in a script
 * without spaces, where nothing marks the end of the title's first word.
 */
const isNamed = (section: { t: string; u: string }, query: string) => {
	if (section.u.includes("#")) {
		return false;
	}
	const title = asTyped(section.t);
	const typed = asTyped(query);
	return (
		title === typed ||
		(UNSPACED.test(typed) && title.startsWith(typed.trimEnd()))
	);
};

/** The weight of a section that every harness's page repeats, such as its GitHub Actions workflows. */
const REPEATED: readonly [RegExp, number] = [
	/\/docs\/harnesses\/[^/]+\/[^/]+\/#/,
	0.9,
];

/**
 * A section's weight, in full where the query's words name its kind of page or
 * hold its command's whole name, and with no loss for a harness's section where
 * they name the harness, or hold the whole command it runs.
 */
const weightOf = (
	section: Pick<Section, "s" | "t" | "u" | "c">,
	query: string,
	asked: readonly string[],
) =>
	KINDS.some(
		(kind) =>
			kind.path.test(section.u) &&
			tokenize(kind.words).some((word) => asked.includes(word)),
	) ||
	(COMMAND.test(section.u) && asTyped(query).includes(asTyped(section.t)))
		? 1
		: (SECTION_WEIGHTS[section.s] ?? 1) *
			(PAGE_WEIGHTS.find(([path]) => path.test(section.u))?.[1] ?? 1) *
			(REPEATED[0].test(section.u) &&
			![section.t, ...(section.c ? [section.c] : [])].some((name) =>
				tokenize(name).every((word) => asked.includes(word)),
			)
				? REPEATED[1]
				: 1);

/**
 * The sections of one locale, searched with BM25F over their titles,
 * headings, and text, from the index the build wrote (`terms.mjs`), so a
 * server only parses it.
 */
export class SearchIndex {
	readonly #sections: readonly Section[];
	readonly #lang: string;
	readonly #terms: readonly string[];
	readonly #offsets: Int32Array;
	readonly #postings: Int32Array;
	readonly #counts: Float32Array;

	constructor(built: BuiltIndex, lang = "en") {
		this.#sections = built.s;
		this.#lang = lang;
		this.#terms = built.t;
		this.#offsets = Int32Array.from(built.o);
		this.#postings = Int32Array.from(built.d);
		this.#counts = Float32Array.from(built.w);
	}

	/** Where the first term not before `word` is, in order. */
	#lowerBound(word: string) {
		let low = 0;
		let high = this.#terms.length;
		while (low < high) {
			const middle = (low + high) >>> 1;
			if ((this.#terms[middle] ?? "") < word) {
				low = middle + 1;
			} else {
				high = middle;
			}
		}
		return low;
	}

	/** A term's place in the index, or -1 where it holds none. */
	#find(term: string) {
		const at = this.#lowerBound(term);
		return this.#terms[at] === term ? at : -1;
	}

	/** How many sections the term at `at` is in. */
	#frequency(at: number) {
		return (this.#offsets[at + 1] ?? 0) - (this.#offsets[at] ?? 0);
	}

	/** How rare the term at `at` is across the sections: the rarer, the more a match on it counts. */
	#idf(at: number) {
		const frequency = this.#frequency(at);
		const total = this.#sections.length;
		return Math.log(1 + (total - frequency + 0.5) / (frequency + 0.5));
	}

	/** How rare the sections holding any of the terms at `ats` are together. */
	#rarity(ats: readonly number[]) {
		const sections = new Set<number>();
		for (const at of ats) {
			const end = this.#offsets[at + 1] ?? 0;
			for (let posting = this.#offsets[at] ?? 0; posting < end; posting++) {
				sections.add(this.#postings[posting] ?? -1);
			}
		}
		const total = this.#sections.length;
		return Math.log(1 + (total - sections.size + 0.5) / (sections.size + 0.5));
	}

	/** The most common terms that `word` starts, besides itself. */
	#starts(word: string) {
		const starts: number[] = [];
		for (
			let at = this.#lowerBound(word);
			at < this.#terms.length && this.#terms[at]?.startsWith(word);
			at++
		) {
			if (this.#terms[at] !== word) {
				starts.push(at);
			}
		}
		return starts
			.sort((a, b) => this.#frequency(b) - this.#frequency(a))
			.slice(0, MAX_STARTS);
	}

	/**
	 * The query's terms as the index holds them: its first distinct words, and
	 * the last also by the terms it starts, as a reader types it.
	 */
	#expand(
		query: string,
	): { term: string; at: number; weight: number; cap?: number }[][] {
		const read = query.slice(0, MAX_QUERY);
		const words = [...new Set(tokenize(read, this.#lang))].slice(0, MAX_WORDS);
		const typed = [...read.normalize("NFKC").toLowerCase().matchAll(WORD)].at(
			-1,
		)?.[0];
		const last = words.at(-1);
		return words.map((word) => {
			const at = this.#find(word);
			const whole = { term: word, at, weight: 1 };
			// A lone character of an unspaced script starts pairs, as a letter starts words.
			if (word !== last || (UNSPACED.test(word) && [...word].length > 1)) {
				return [whole];
			}
			// The word as typed too, before its stem drops an ending it may not have yet.
			const starts = new Set([
				...this.#starts(word),
				...(typed && typed !== word ? this.#starts(typed) : []),
			]);
			// A term the word only starts counts no rarer than the start itself,
			// which reaches every section any of its terms is in: so a common
			// completion, the one a reader is likeliest typing, ranks as a rare
			// one does, and the word whole, held in fewer sections, outranks both.
			const cap = this.#rarity([at, ...starts].filter((each) => each !== -1));
			// One letter is a word just begun: whole, it is mostly a short flag
			// such as `-r`, so it counts no rarer than the terms it starts.
			return [
				[...word].length === 1 ? { ...whole, cap } : whole,
				...[...starts].map((start) => ({
					term: this.#terms[start] ?? "",
					at: start,
					weight: PREFIX_WEIGHT,
					cap,
				})),
			];
		});
	}

	search(
		query: string,
		options: { section?: string | undefined; limit?: number } = {},
	): Hit[] {
		const groups = this.#expand(query);
		if (groups.length === 0) {
			return [];
		}
		// Every word of the query must be in the section: each word scores only
		// the sections every word before it is in.
		let scores: Map<number, number> | undefined;
		for (const group of groups) {
			const best = new Map<number, number>();
			for (const { at, weight, cap } of group) {
				if (at === -1) {
					continue;
				}
				const idf = Math.min(this.#idf(at), cap ?? Number.POSITIVE_INFINITY);
				const end = this.#offsets[at + 1] ?? 0;
				for (let posting = this.#offsets[at] ?? 0; posting < end; posting++) {
					const index = this.#postings[posting] ?? -1;
					if (scores && !scores.has(index)) {
						continue;
					}
					const count = this.#counts[posting] ?? 0;
					const score = (weight * idf * count * (K1 + 1)) / (count + K1);
					if (score > (best.get(index) ?? 0)) {
						best.set(index, score);
					}
				}
			}
			const before = scores;
			scores = new Map(
				[...best].map(([index, score]) => [
					index,
					score + (before?.get(index) ?? 0),
				]),
			);
			if (scores.size === 0) {
				return [];
			}
		}
		const read = query.slice(0, MAX_QUERY);
		const asked = tokenize(read);
		const ranked = [...(scores ?? [])]
			.flatMap(([index, score]) => {
				const section = this.#sections[index];
				if (!section || (options.section && section.s !== options.section)) {
					return [];
				}
				return [
					{
						section,
						score:
							score *
							weightOf(section, read, asked) *
							(isNamed(section, read) ? NAMED_WEIGHT : 1),
					},
				];
			})
			.sort((a, b) => b.score - a.score);
		const top = ranked[0]?.score ?? 1;
		const terms = groups.flat();
		return ranked.slice(0, options.limit ?? 8).map(({ section, score }) => ({
			path: section.u,
			title: section.t,
			heading: section.h,
			section: section.s,
			score: Math.round((score / top) * 100) / 100,
			markdown: section.m,
			// The heading shows on its own, so the snippet starts after it.
			snippet: snippet(plain(section.m.replace(/^#{1,6} .*\n*/, "")), terms),
		}));
	}
}

/** About 160 characters of text from just before the first term found. */
const snippet = (text: string, terms: readonly { term: string }[]): string => {
	const lower = text.toLowerCase();
	const at = Math.min(
		...terms
			.map(({ term }) => lower.indexOf(term))
			.filter((index) => index >= 0),
	);
	const start = Number.isFinite(at) ? Math.max(0, at - 40) : 0;
	const end = Math.min(text.length, start + 160);
	return `${start > 0 ? "…" : ""}${text.slice(start, end).trim()}${end < text.length ? "…" : ""}`;
};

/**
 * The endpoint's answer for agents: the best sections as Markdown, each with
 * its URL and score. Each URL is the section's path after `origin`, which is
 * empty where the URLs are root-relative.
 */
export const hitsMarkdown = (
	query: string,
	hits: readonly Hit[],
	origin: string,
) => {
	const parts = [
		// The query on one line, so it cannot start a heading or a list of its own.
		`# Search: ${query.replace(/\s+/g, " ").trim()}`,
		...(hits.length === 0 ? ["No sections match."] : []),
		...hits.map((hit) =>
			[
				`## ${hit.heading ?? hit.title}`,
				[
					`- URL: ${origin}${hit.path}`,
					`- Score: ${hit.score.toFixed(2)}`,
				].join("\n"),
				hit.markdown.replace(/^#{1,6} .*\n*/, ""),
			].join("\n\n"),
		),
	];
	return `${parts.join("\n\n")}\n`;
};
