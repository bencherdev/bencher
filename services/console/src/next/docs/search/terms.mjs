// Plain JavaScript: the build (`build/search.mjs`) builds each locale's index
// with it before anything compiles, and the server reads a query with it.

/**
 * @typedef {object} Section A section of a page, as the build cuts it (`build/sections.mjs`).
 * @property {string} u The section's path, with its heading's id.
 * @property {string} t The page's title.
 * @property {string} [h] The section's heading; none for a page's opening.
 * @property {string} s The docs section, or `learn`.
 * @property {string} m The section as Markdown.
 * @property {string} [c] The command its page is about, as `cargo bench`.
 */

/**
 * @typedef {object} BuiltIndex A locale's index, ready to search once parsed.
 * @property {Section[]} s The sections.
 * @property {string[]} t Every term, in order.
 * @property {number[]} o Where each term's sections start in `d` and `w`, and where the last ends.
 * @property {number[]} d The sections each term is in, by their place in `s`.
 * @property {number[]} w The term's weighted count in each of those sections.
 */

// Scripts written without spaces between words, searched by their pairs of
// characters, and the long mark, which Unicode puts in none of them.
export const UNSPACED =
	/[ー\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u;
/** A word, which ends where an unspaced script starts or stops, as in `APIキー`, or a date whole. */
export const WORD = new RegExp(
	`\\d{4}-\\d{2}-\\d{2}|${UNSPACED.source}+|(?:(?!${UNSPACED.source})[\\p{L}\\p{N}_])+`,
	"gu",
);
const DATE = /^\d{4}-\d{2}-\d{2}$/;

// Names a stem would turn into another word, as German turns Bencher into bench.
const NAMES = new Set([
	"bencher",
	"docker",
	"kubernetes",
	"jenkins",
	"postgres",
]);

/**
 * A word's stem in a locale whose plurals and common endings are cheap to
 * drop: the whole of English's, and the plurals of the others. A stem keeps
 * at least five letters where it drops a German ending. A French, Spanish, or
 * Portuguese word in `e` loses it, as its plural in `es` does.
 *
 * @type {Readonly<Record<string, (word: string) => string>>}
 */
const STEMS = {
	en: (word) => {
		let stem = word;
		if (stem.length <= 3) {
			return stem;
		}
		if (stem.endsWith("ies") && stem.length > 4) {
			stem = `${stem.slice(0, -3)}y`;
		} else if (stem.endsWith("sses")) {
			stem = stem.slice(0, -2);
		} else if (stem.endsWith("s") && !/(?:ss|us|is)$/.test(stem)) {
			stem = stem.slice(0, -1);
		}
		for (const ending of ["ing", "ed"]) {
			if (stem.endsWith(ending) && stem.length - ending.length >= 4) {
				stem = stem.slice(0, -ending.length);
				// running, run
				if (/([^aeiouylsz])\1$/.test(stem)) {
					stem = stem.slice(0, -1);
				}
				break;
			}
		}
		return stem.length > 4 && stem.endsWith("e") ? stem.slice(0, -1) : stem;
	},
	de: (word) => {
		const ending = /(?:en|er|e|n|s)$/.exec(word)?.[0] ?? "";
		return word.length - ending.length >= 5
			? word.slice(0, word.length - ending.length)
			: word;
	},
	es: (word) => (word.length > 4 ? word.replace(/(?:es|s|e)$/, "") : word),
	fr: (word) => (word.length > 4 ? word.replace(/(?:es|s|x|e)$/, "") : word),
	pt: (word) => (word.length > 4 ? word.replace(/(?:es|s|e)$/, "") : word),
	ru: (word) => word.replace(/(?<=.{4})[иы]$/, ""),
};

/**
 * The terms of a text: its words, lowercased and stemmed in the locale where
 * that is cheap, and each pair of characters of a word in an unspaced script.
 *
 * @param {string} text
 * @param {string} [lang]
 * @returns {string[]}
 */
export const tokenize = (text, lang = "en") => {
	const stem = STEMS[lang];
	return [...text.normalize("NFKC").toLowerCase().matchAll(WORD)].flatMap(
		([word]) => {
			// A date is one term, with a mark that no word starts with, so a
			// version's numbers match no release's date, whole or begun.
			if (DATE.test(word)) {
				return [`=${word}`];
			}
			if (!UNSPACED.test(word)) {
				return [stem && !NAMES.has(word) ? stem(word) : word];
			}
			const characters = [...word];
			return characters.length === 1
				? characters
				: characters
						.slice(0, -1)
						.map((character, index) => `${character}${characters[index + 1]}`);
		},
	);
};

/**
 * The plain text of a section's Markdown, as a snippet shows it.
 *
 * @param {string} markdown
 */
export const plain = (markdown) =>
	markdown
		.replace(/```[^\n]*\n([\s\S]*?)```/g, "$1")
		.replace(/^#+\s*/gm, "")
		.replace(/^>\s?/gm, "")
		.replace(/^\|(?: *-{3,} *\|)+$/gm, "")
		.replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
		.replace(/[*`|]/g, "")
		.replace(/\s+/g, " ")
		.trim();

/**
 * The generated pages, each kind with the words that name it, which a page's
 * own text leaves out: `bencher run` lists its flags and never says "flags".
 */
export const KINDS = [
	{ path: /\/docs\/reference\/cli\//, words: "flags options" },
	{ path: /\/docs\/api\//, words: "API" },
];

const B = 0.75;
/** The generated reference pages and harness sections, which are many and short. */
const GENERATED =
	/\/docs\/reference\/(?:cli|errors)\/|\/docs\/harnesses\/[^/]+\/[^/]+\/#/;

/**
 * The fields of a section, each weighed against the text: a page's title in
 * its opening, so a query that names a page finds the page first; a section's
 * heading; the page's title again in each of its sections, lightly; and the
 * text.
 */
const WEIGHTS = { title: 12, heading: 3, page: 0.5, text: 1 };
/**
 * The most a term counts in a section's text, just under its weight in a
 * title: a short list that repeats a word in each item, as the harnesses' does,
 * ranks after the page named for the word.
 */
const MOST_TEXT = 11;
const FIELDS = /** @type {(keyof typeof WEIGHTS)[]} */ (Object.keys(WEIGHTS));

/**
 * A locale's index for BM25F: each term's sections, with its count in each
 * field weighed and normalized by the field's length, summed.
 *
 * @param {readonly Section[]} sections
 * @param {string} [lang]
 * @returns {BuiltIndex}
 */
export const buildIndex = (sections, lang = "en") => {
	/** @param {string} text */
	const counted = (text) => {
		/** @type {Map<string, number>} */
		const terms = new Map();
		const tokens = tokenize(text, lang);
		for (const term of tokens) {
			terms.set(term, (terms.get(term) ?? 0) + 1);
		}
		// A date adds no length, so a release that has one ranks as one without.
		return {
			terms,
			length: tokens.filter((term) => !term.startsWith("=")).length,
		};
	};
	// A page's first section is its opening, whether or not it has a heading.
	/** @param {Section | undefined} section */
	const pageOf = (section) => section?.u.split("#")[0];
	const fields = sections.map((section, index) => {
		const opening = pageOf(sections[index - 1]) !== pageOf(section);
		return {
			title: counted(opening ? section.t : ""),
			// A page's opening has no heading, so its kind takes the place.
			heading: counted(
				section.h ??
					KINDS.find(({ path }) => opening && path.test(section.u))?.words ??
					"",
			),
			page: counted(opening ? "" : section.t),
			text: counted(plain(section.m)),
		};
	});
	// Each field's average length is over the sections that have it, leaving
	// out the generated CLI and error pages: their many short sections would
	// otherwise move the written pages' ranking among themselves.
	const average = Object.fromEntries(
		FIELDS.map((field) => {
			const lengths = fields
				.filter(
					(_each, index) =>
						!GENERATED.test(sections[index]?.u ?? "") &&
						(field !== "heading" || sections[index]?.h !== undefined),
				)
				.map((each) => each[field].length)
				.filter((length) => length > 0);
			return [
				field,
				lengths.reduce((sum, length) => sum + length, 0) /
					(lengths.length || 1) || 1,
			];
		}),
	);
	/** @type {Map<string, { d: number[], w: number[] }>} */
	const postings = new Map();
	for (const [index, each] of fields.entries()) {
		/** @type {Map<string, number>} */
		const weighted = new Map();
		for (const field of FIELDS) {
			const { terms, length } = each[field];
			const norm = 1 - B + (B * length) / average[field];
			for (const [term, count] of terms) {
				const weight = (WEIGHTS[field] * count) / norm;
				weighted.set(
					term,
					(weighted.get(term) ?? 0) +
						(field === "text" ? Math.min(weight, MOST_TEXT) : weight),
				);
			}
		}
		for (const [term, count] of weighted) {
			let posting = postings.get(term);
			if (!posting) {
				posting = { d: [], w: [] };
				postings.set(term, posting);
			}
			posting.d.push(index);
			posting.w.push(Math.round(count * 1000) / 1000);
		}
	}
	const t = [...postings.keys()].sort();
	/** @type {BuiltIndex} */
	const built = { s: [...sections], t, o: [0], d: [], w: [] };
	for (const term of t) {
		const posting = postings.get(term);
		for (const [at, section] of (posting?.d ?? []).entries()) {
			built.d.push(section);
			built.w.push(posting?.w[at] ?? 0);
		}
		built.o.push(built.d.length);
	}
	return built;
};
