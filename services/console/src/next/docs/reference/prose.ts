/** Plain text or inline code. */
export interface Words {
	kind: "text" | "code";
	text: string;
}

/** A run of a generated description: plain text, inline code, or a link of them. */
export type Segment = Words | { kind: "link"; words: Words[]; href: string };

/** Inline code, a Markdown link, or a bare address, which ends before the punctuation after it. */
const INLINE =
	/`([^`]+)`|\[([^\]]+)\]\(([^)\s]+)\)|(https:\/\/[\w./#%&=?~+:@-]*[\w/])/g;

/** A link's words, whose inline code the backticks set apart. */
const wordsOf = (label: string): Words[] =>
	label
		.split("`")
		.map((text, index): Words => ({ kind: index % 2 ? "code" : "text", text }))
		.filter(({ text }) => text.length > 0);

/** The runs of one paragraph of a description from the CLI, the API, or a catalog. */
export const segments = (text: string): Segment[] => {
	const out: Segment[] = [];
	let at = 0;
	for (const match of text.matchAll(INLINE)) {
		const index = match.index ?? 0;
		if (index > at) {
			out.push({ kind: "text", text: text.slice(at, index) });
		}
		const [, code, label, href, address] = match;
		if (code !== undefined) {
			out.push({ kind: "code", text: code });
		} else if (label !== undefined && href !== undefined) {
			out.push({ kind: "link", words: wordsOf(label), href });
		} else if (address !== undefined) {
			out.push({ kind: "link", words: wordsOf(address), href: address });
		}
		at = index + match[0].length;
	}
	if (at < text.length) {
		out.push({ kind: "text", text: text.slice(at) });
	}
	return out;
};

/** A description's paragraphs, split on its blank lines. */
export const paragraphs = (text: string): string[] =>
	text
		.split(/\n\s*\n/)
		.map((paragraph) => paragraph.trim())
		.filter((paragraph) => paragraph.length > 0);
