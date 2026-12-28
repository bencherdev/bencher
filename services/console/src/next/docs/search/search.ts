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
	/** What the query asks for that the section does not hold, as typed in lowercase. */
	missing: string[];
}

/** The most of a query a search reads: its first characters, and its first distinct words. */
export const MAX_QUERY = 256;
const MAX_WORDS = 16;
/** The most terms a word stands for by a part of them, the most common first. */
const MAX_TERMS = 24;
/** The most words, from the last, looked for in every term of the index: by their end, or with a wrong letter. */
const MAX_SCANS = 4;

const K1 = 1.2;
// A term that a word is only a part of, or differs from by one letter.
const PART_WEIGHT = 0.7;
/**
 * The fewest letters a word needs to stand for the terms it starts, and for
 * those it ends or nearly is. The last word, still typed, starts terms from its first.
 */
const LETTERS = { starts: 3, near: 5 };
/** The least a section scores against the best where it misses a word. */
const FLOOR = 0.3;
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

/** Whether the terms differ by one letter: one more, one less, another, or two that changed places. */
const isNear = (a: string, b: string) => {
	let same = 0;
	while (same < a.length && a[same] === b[same]) {
		same++;
	}
	const [x, y] = [a.slice(same), b.slice(same)];
	return (
		x.slice(1) === y ||
		x === y.slice(1) ||
		x.slice(1) === y.slice(1) ||
		(x[0] === y[1] && x[1] === y[0] && x.slice(2) === y.slice(2))
	);
};

/** What each section holds of a word or a query: its score, the rarity of the terms it holds, and their number. */
interface Tally {
	score: Float64Array;
	held: Float64Array;
	terms: Uint8Array;
}

const tally = (size: number): Tally => ({
	score: new Float64Array(size),
	held: new Float64Array(size),
	terms: new Uint8Array(size),
});

const increase = (
	amounts: Float64Array | Uint8Array,
	index: number,
	amount = 0,
) => {
	amounts[index] = (amounts[index] ?? 0) + amount;
};

/**
 * How many of a word's terms a section needs to hold the word: half, up to 2.
 * So `알림을` finds `알림`, which is most of it, and a longer word is not found
 * by one pair of its characters, which is in too many others.
 */
const enough = (terms: number) => Math.min(2, Math.ceil(terms / 2));

/** A term of the index that a term of the query stands for. */
interface Match {
	term: string;
	at: number;
	weight: number;
	/** How rare it counts in a section. */
	rarity: number;
}

/** A term of the query, with the index's terms it stands for, none where no section holds it. */
interface Asked {
	matches: Match[];
	/** How much it counts in the query. */
	rarity: number;
	/** Whether it is still typed, so a term it only starts counts in full. */
	begun: boolean;
}

/** A word of the query as typed, and its terms: one, or a pair for each character but the last of an unspaced script. */
interface Word {
	typed: string;
	terms: string[];
	/** Those that no word before it has, up to the most a search reads. */
	fresh: string[];
}

/** What is missing of a word where a section holds only the terms at `held`: all of it, or the characters that none of its pairs holds. */
const missingOf = (
	{ typed, terms }: Word,
	asked: ReadonlyMap<string, Asked>,
	held: ReadonlyMap<number, string>,
) => {
	// A term past the most a search reads is not asked for.
	const holds = terms.map(
		(term) => asked.get(term)?.matches.some(({ at }) => held.has(at)) ?? true,
	);
	const count = holds.filter(Boolean).length;
	if (count === terms.length) {
		return [];
	}
	return count < enough(terms.length)
		? [typed]
		: [...typed]
				.map((character, at) => (holds[at - 1] || holds[at] ? " " : character))
				.join("")
				.split(" ")
				.filter(Boolean);
};

/** What a page gains where the query names it, so it wins a near tie with a section that only mentions the word. */
const NAMED_WEIGHT = 1.1;

/** The query's words that the docs hold, read once for every section they are weighed against. */
interface Query {
	/** The words as typed. */
	typed: string;
	/** Their terms, in English, as the names of pages and commands are. */
	asked: ReadonlySet<string>;
	/** Whether they start a page's title where nothing marks the end of the title's first word. */
	isUnspaced: boolean;
	/** The kinds of page they name. */
	kinds: readonly RegExp[];
}

const queryOf = (words: readonly string[]): Query => {
	const typed = ` ${words.join(" ")} `;
	const asked = new Set(tokenize(typed));
	return {
		typed,
		asked,
		isUnspaced: UNSPACED.test(typed),
		kinds: KINDS.filter(({ words }) =>
			tokenize(words).some((word) => asked.has(word)),
		).map(({ path }) => path),
	};
};

/**
 * Whether the query is a page's title as typed, or starts one in a script
 * without spaces, where nothing marks the end of the title's first word.
 */
const isNamed = (
	section: { t: string; u: string },
	{ typed, isUnspaced }: Query,
) => {
	if (section.u.includes("#")) {
		return false;
	}
	const title = asTyped(section.t);
	return title === typed || (isUnspaced && title.startsWith(typed.trimEnd()));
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
	{ typed, asked, kinds }: Query,
) =>
	kinds.some((path) => path.test(section.u)) ||
	(COMMAND.test(section.u) && typed.includes(asTyped(section.t)))
		? 1
		: (SECTION_WEIGHTS[section.s] ?? 1) *
			(PAGE_WEIGHTS.find(([path]) => path.test(section.u))?.[1] ?? 1) *
			(REPEATED[0].test(section.u) &&
			![section.t, ...(section.c ? [section.c] : [])].some((name) =>
				tokenize(name).every((word) => asked.has(word)),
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

	/** How rare the sections holding any of the terms at `ats` are: the rarer, the more a match on them counts. */
	#rarity(ats: readonly number[]) {
		const total = this.#sections.length;
		const isHeld = new Uint8Array(total);
		let frequency = 0;
		for (const at of ats) {
			const end = this.#offsets[at + 1] ?? 0;
			for (let posting = this.#offsets[at] ?? 0; posting < end; posting++) {
				const index = this.#postings[posting] ?? 0;
				frequency += 1 - (isHeld[index] ?? 0);
				isHeld[index] = 1;
			}
		}
		return Math.log(1 + (total - frequency + 0.5) / (frequency + 0.5));
	}

	/** The most common of the terms at `ats`. */
	#common(ats: readonly number[]) {
		return [...ats]
			.sort((a, b) => this.#frequency(b) - this.#frequency(a))
			.slice(0, MAX_TERMS);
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
		return this.#common(starts);
	}

	/** The most common terms that `holds` is true of. */
	#where(holds: (term: string) => boolean) {
		const ats: number[] = [];
		this.#terms.forEach((term, at) => {
			if (holds(term)) {
				ats.push(at);
			}
		});
		return this.#common(ats);
	}

	/** The terms that `word` starts, where it is long enough or still typed. */
	#begins(word: string, typed: string, begun: boolean) {
		if (!begun && [...typed].length < LETTERS.starts) {
			return [];
		}
		// Its stem drops an ending that a word still typed may not have. The stem
		// of a finished word starts others that the word does not, as `booking`
		// would `bookworm`.
		const begins = new Set(begun ? [word, typed] : [typed]);
		return [
			...new Set([...begins].flatMap((each) => this.#starts(each))),
		].filter((at) => this.#terms[at] !== word);
	}

	/**
	 * The terms that `word` ends, alone or as a part of a name such as
	 * `upper_boundary`, or else those that differ from it by one letter after
	 * the first, which a reader seldom gets wrong.
	 */
	#nears(word: string) {
		const ends = this.#where(
			(term) => term.endsWith(word) || term.includes(`_${word}`),
		);
		return ends.length > 0
			? ends
			: this.#where(
					(term) =>
						Math.abs(term.length - word.length) <= 1 &&
						term[0] === word[0] &&
						isNear(term, word),
				);
	}

	/** What a term of the query stands for: itself, and the terms at `ats`, which hold it in part. */
	#ask(term: string, ats: readonly number[], begun: boolean): Asked {
		const at = this.#find(term);
		// A term the word only starts counts no rarer than the start itself,
		// which reaches every section any of its terms is in: so a common
		// completion, the one a reader is likeliest typing, ranks as a rare
		// one does, and the word whole, held in fewer sections, outranks both.
		const rarity = this.#rarity(at === -1 ? ats : [at, ...ats]);
		const parts = ats.map((each) => ({
			term: this.#terms[each] ?? "",
			at: each,
			weight: PART_WEIGHT,
			rarity,
		}));
		if (at === -1) {
			return { matches: parts, rarity, begun };
		}
		// One letter is a word just begun: whole, it is mostly a short flag
		// such as `-r`, so it counts no rarer than the terms it starts.
		const whole = [...term].length === 1 ? rarity : this.#rarity([at]);
		return {
			matches: [{ term, at, weight: 1, rarity: whole }, ...parts],
			rarity,
			begun,
		};
	}

	/** The query's words, up to its first distinct terms. */
	#words(read: string): Word[] {
		const seen = new Set<string>();
		return [...read.normalize("NFKC").toLowerCase().matchAll(WORD)].map(
			([typed]) => {
				const terms = tokenize(typed, this.#lang);
				return {
					typed,
					terms,
					fresh: terms.filter((term) => {
						const isNew = !seen.has(term) && seen.size < MAX_WORDS;
						return isNew && seen.add(term);
					}),
				};
			},
		);
	}

	/** Adds a word's score and its part of the query to each section that holds it, and returns whether any does. */
	#addWord(terms: readonly Asked[], query: Tally) {
		const size = this.#sections.length;
		const word = tally(size);
		for (const { matches, rarity: asked, begun } of terms) {
			const best = new Float64Array(size);
			const part = new Float64Array(size);
			for (const { at, weight, rarity } of matches) {
				const end = this.#offsets[at + 1] ?? 0;
				for (let posting = this.#offsets[at] ?? 0; posting < end; posting++) {
					const index = this.#postings[posting] ?? 0;
					const count = this.#counts[posting] ?? 0;
					best[index] = Math.max(
						best[index] ?? 0,
						(weight * rarity * count * (K1 + 1)) / (count + K1),
					);
					part[index] = Math.max(part[index] ?? 0, begun ? 1 : weight);
				}
			}
			part.forEach((held, index) => {
				if (held > 0) {
					increase(word.score, index, best[index]);
					increase(word.held, index, asked * held);
					increase(word.terms, index, 1);
				}
			});
		}
		let isHeld = false;
		word.terms.forEach((count, index) => {
			if (count >= enough(terms.length)) {
				isHeld = true;
				increase(query.score, index, word.score[index]);
				increase(query.held, index, word.held[index]);
				increase(query.terms, index, count);
			}
		});
		return isHeld;
	}

	/** Whether the section at `index` holds the term at `at`. */
	#holds(index: number, at: number) {
		return this.#postings
			.subarray(this.#offsets[at], this.#offsets[at + 1])
			.includes(index);
	}

	/** A term of a word of the query, and whether the word was looked for in every term of the index. */
	#read(term: string, typed: string, begun: boolean, canScan: boolean) {
		// A lone character of an unspaced script starts pairs, as a letter starts words.
		if (UNSPACED.test(term) && [...term].length > 1) {
			return { asked: this.#ask(term, [], true), isScan: false };
		}
		const begins = this.#begins(term, typed, begun);
		const isScan =
			canScan &&
			begins.length === 0 &&
			this.#find(term) === -1 &&
			[...typed].length >= LETTERS.near &&
			// A number that is not in the docs is not another number.
			!/\d/.test(typed);
		return {
			asked: this.#ask(term, isScan ? this.#nears(term) : begins, begun),
			isScan,
		};
	}

	/** What the sections hold of the query's words, and which of its terms are in no word that a section holds. */
	#weigh(words: readonly Word[]) {
		const asked = new Map<string, Asked>();
		const unknown = new Set<string>();
		const sums = tally(this.#sections.length);
		let [known, total, scans] = [0, 0, 0];
		// The last word that a section holds may still be typed.
		let begun = true;
		for (const { typed, fresh } of words
			.filter((word) => word.fresh.length > 0)
			.reverse()) {
			const terms = fresh.map((term) => {
				const read = this.#read(term, typed, begun, scans < MAX_SCANS);
				scans += Number(read.isScan);
				asked.set(term, read.asked);
				return read.asked;
			});
			if (this.#addWord(terms, sums)) {
				begun = false;
				const held = terms.filter(({ matches }) => matches.length > 0);
				known += held.length;
				total += held.reduce((sum, { rarity }) => sum + rarity, 0);
			} else {
				for (const term of fresh) {
					unknown.add(term);
				}
			}
		}
		return { asked, unknown, sums, known, total };
	}

	/**
	 * The best sections for a query. A section's score is that of the words it
	 * holds, times their share of the query, where a rare word counts more: so a
	 * section with every word mostly ranks first, and one without some is still
	 * found. A word that no section holds changes nothing but `missing`, though
	 * it takes one of the `MAX_WORDS` that a search reads, and can take one of
	 * its `MAX_SCANS`. A word past `MAX_WORDS` is not in `missing` either.
	 */
	search(
		query: string,
		options: { section?: string | undefined; limit?: number } = {},
	): Hit[] {
		const words = this.#words(query.slice(0, MAX_QUERY));
		const { asked, unknown, sums, known, total } = this.#weigh(words);
		const named = queryOf(
			words
				.filter(({ terms }) =>
					terms.some((term) =>
						// A word past the most a search reads may still be a part of a name.
						asked.has(term) ? !unknown.has(term) : this.#find(term) !== -1,
					),
				)
				.map(({ typed }) => typed),
		);
		const found: {
			index: number;
			section: Section;
			hasAll: boolean;
			isWhole: boolean;
			score: number;
		}[] = [];
		this.#sections.forEach((section, index) => {
			const share = (sums.held[index] ?? 0) / total;
			if (!(share > 0) || (options.section && section.s !== options.section)) {
				return;
			}
			// Its shares add up to 1 but for their rounding.
			const isWhole = share > 1 - 1e-9;
			found.push({
				index,
				section,
				hasAll: sums.terms[index] === known,
				isWhole,
				score:
					(sums.score[index] ?? 0) *
					share *
					weightOf(section, named) *
					(isWhole && isNamed(section, named) ? NAMED_WEIGHT : 1),
			});
		});
		// A section without a word ranks under every one the query names.
		const cap = Math.min(
			...found
				.filter(
					({ section, isWhole }) =>
						isWhole && asTyped(section.h ?? section.t) === named.typed,
				)
				.map(({ score }) => score),
		);
		const ranked = found
			.map((each) =>
				each.isWhole ? each : { ...each, score: Math.min(each.score, cap) },
			)
			.sort(
				(a, b) => b.score - a.score || Number(b.isWhole) - Number(a.isWhole),
			);
		const top = ranked[0]?.score ?? 1;
		const matches = new Map(
			[...asked.values()].flatMap((each) =>
				each.matches.map(({ at, term }) => [at, term] as const),
			),
		);
		const typed = new Map(words.map((word) => [word.typed, word]));
		return ranked
			.filter(({ hasAll, score }) => hasAll || score >= FLOOR * top)
			.slice(0, options.limit ?? 8)
			.map(({ index, section, score }) => {
				const held = new Map(
					[...matches].filter(([at]) => this.#holds(index, at)),
				);
				return {
					path: section.u,
					title: section.t,
					heading: section.h,
					section: section.s,
					score: Math.round((score / top) * 100) / 100,
					markdown: section.m,
					// The heading shows on its own, so the snippet starts after it.
					snippet: snippet(plain(section.m.replace(/^#{1,6} .*\n*/, "")), [
						...held.values(),
					]),
					missing: [...typed.values()].flatMap((word) =>
						missingOf(word, asked, held),
					),
				};
			});
	}
}

/** About 160 characters of text from just before the first term found. */
const snippet = (text: string, terms: readonly string[]): string => {
	const lower = text.toLowerCase();
	const at = Math.min(
		...terms.map((term) => lower.indexOf(term)).filter((index) => index >= 0),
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
					...(hit.missing.length > 0
						? [
								`- Missing words: ${hit.missing.map((word) => `\`${word}\``).join(", ")}`,
							]
						: []),
				].join("\n"),
				hit.markdown.replace(/^#{1,6} .*\n*/, ""),
			].join("\n\n"),
		),
	];
	return `${parts.join("\n\n")}\n`;
};
