/** A line of a twin outside its code blocks, and where it starts. */
interface Line {
	text: string;
	start: number;
}

/** A section of a twin, as the MCP server's `read_docs` returns it. */
export interface ReadSection {
	markdown: string;
	/** The line it ends before, or undefined at the end of the page. */
	next: string | undefined;
}

/** A twin's lines, its code blocks aside. */
const linesOf = (markdown: string) => {
	const lines: Line[] = [];
	let fence = 0;
	let start = 0;
	for (const text of markdown.split(/(?<=\n)/)) {
		const [, marks = "", rest = ""] =
			/^[\d >\-.]*(`*)(.*?)\s*$/s.exec(text) ?? [];
		if (fence > 0) {
			if (marks.length >= fence && rest === "") {
				fence = 0;
			}
		} else if (marks.length >= 3 && !rest.includes("`")) {
			fence = marks.length;
		} else {
			lines.push({ text, start });
		}
		start += text.length;
	}
	return lines;
};

/** A line past its indent and its list markers. */
const contentOf = (text: string) => text.replace(/^ *(?:(?:-|\d+\.) +)*/, "");

const levelOf = (text: string) =>
	/^(#+) /.exec(contentOf(text))?.[1]?.length ?? 0;

const indentOf = (text: string) => text.search(/[^ ]/);

/** The anchors a line is marked with: a heading's own and its older ones, or a flag's. */
export const anchorsIn = (text: string) =>
	levelOf(text) > 0
		? [...text.matchAll(/ \{#([^}]+)\}/g)].map(([, anchor = ""]) => anchor)
		: [/^`[^`]*` \{#([^}]+)\}/.exec(contentOf(text))?.[1] ?? []].flat();

/**
 * Reads sections of a twin by the rules of `plus/api_mcp/src/docs/markdown.rs`,
 * which the build of the console cannot run.
 */
export const reader = (markdown: string) => {
	const lines = linesOf(markdown);
	const at = new Map<string, number>();
	for (const [index, { text }] of lines.entries()) {
		for (const anchor of anchorsIn(text)) {
			at.set(anchor, at.get(anchor) ?? index);
		}
	}
	return (anchor: string): ReadSection | undefined => {
		const index = at.get(anchor);
		const opening = index === undefined ? undefined : lines[index];
		if (index === undefined || !opening) {
			return undefined;
		}
		const level = levelOf(opening.text);
		const next = lines
			.slice(index + 1)
			.find(({ text }) =>
				level > 0
					? levelOf(text) > 0 && levelOf(text) <= level
					: text.trim() !== "" && indentOf(text) <= indentOf(opening.text),
			);
		return {
			markdown: markdown.slice(opening.start, next?.start).trimEnd(),
			next: next?.text.trim(),
		};
	};
};
