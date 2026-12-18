/** A heading the table of contents lists. */
export interface TocEntry {
	id: string;
	text: string;
	/** 2 for a section, 3 for one under it. */
	depth: 2 | 3;
}

const HEADING = /<h([23])\b([^>]*)>([\s\S]*?)<\/h\1>/gi;
const ID = /\bid\s*=\s*(?:"([^"]*)"|'([^']*)')/i;
// A heading's own link carries no text, only its accessible name.
const OWN_LINK =
	/<a\b[^>]*\bclass\s*=\s*"[^"]*\banchor\b[^"]*"[^>]*>[\s\S]*?<\/a>/gi;
const TAG = /<[^>]+>/g;

const ENTITIES: Readonly<Record<string, string>> = {
	amp: "&",
	lt: "<",
	gt: ">",
	quot: '"',
	apos: "'",
	nbsp: " ",
};

export const decodeEntities = (text: string) =>
	text.replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (whole, name: string) => {
		if (name[0] === "#") {
			const code =
				name[1] === "x" || name[1] === "X"
					? Number.parseInt(name.slice(2), 16)
					: Number.parseInt(name.slice(1), 10);
			return Number.isFinite(code) ? String.fromCodePoint(code) : whole;
		}
		return ENTITIES[name.toLowerCase()] ?? whole;
	});

/** The text of an HTML fragment, its tags dropped and its entities read, with its spaces collapsed. */
export const htmlText = (html: string) =>
	decodeEntities(html.replace(OWN_LINK, "").replace(TAG, ""))
		// A word joiner keeps `--flag` from breaking, and means nothing in a list.
		.replace(/⁠/g, "")
		.replace(/\s+/g, " ")
		.trim();

/** The second- and third-level headings of a page's HTML that have an id, in order. */
export const tocOf = (html: string): TocEntry[] =>
	[...html.matchAll(HEADING)].flatMap(([, level, attributes, inner]) => {
		const [, double, single] = attributes?.match(ID) ?? [];
		const id = double ?? single;
		const text = htmlText(inner ?? "");
		return id && text ? [{ id, text, depth: level === "2" ? 2 : 3 }] : [];
	});
