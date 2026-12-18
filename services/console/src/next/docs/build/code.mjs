// The docs' code blocks, shared by the Markdown pipeline (`astro.config.mjs`)
// and the docs' Astro components. Plain JavaScript, since the config loads it
// before anything compiles.

/** The project slug every sample is written with, which a signed in reader sees as their own. */
export const SAMPLE_PROJECT = "project-abc4567-wxyz123456789";

const PLAIN_TEXT = "var(--color-text-primary)";
const COMMENT_TEXT = "var(--color-text-faint)";
const MARK_TEXT = "var(--color-text-muted)";
const FLAG_TEXT = "var(--color-text-blue)";
const STRING_TEXT = "var(--color-text-green)";
const KEY_TEXT = "var(--color-text-teal)";

/**
 * The code's colors, each a design system token, so a block follows the theme
 * as the console's code does: flags blue, strings and numbers green, keys teal.
 */
export const BENCHER_THEME = {
	name: "bencher",
	type: "dark",
	colors: {
		"editor.foreground": PLAIN_TEXT,
		"editor.background": "transparent",
	},
	fg: PLAIN_TEXT,
	// The frame around the code draws its background, once.
	bg: "transparent",
	settings: [
		{ settings: { foreground: PLAIN_TEXT } },
		{
			scope: ["comment", "punctuation.definition.comment"],
			settings: { foreground: COMMENT_TEXT },
		},
		{
			scope: [
				"string",
				"constant.numeric",
				"constant.language",
				"constant.character",
				"markup.inline.raw",
			],
			settings: { foreground: STRING_TEXT },
		},
		{
			scope: [
				"entity.name.tag",
				"support.type.property-name",
				"meta.object-literal.key",
				"keyword",
				"storage",
				"entity.other.attribute-name",
			],
			settings: { foreground: KEY_TEXT },
		},
		{
			scope: [
				"variable",
				"variable.parameter",
				"constant.other.option",
				"support.function",
				"entity.name.function",
				"entity.name.type",
				"support.type",
			],
			settings: { foreground: FLAG_TEXT },
		},
		{
			scope: [
				"punctuation",
				"keyword.operator",
				"meta.brace",
				"constant.character.escape.line-continuation",
			],
			settings: { foreground: MARK_TEXT },
		},
		{
			// A command and its plain arguments, and a YAML block's script, as written.
			scope: [
				"entity.name.command",
				"string.unquoted.argument",
				"string.unquoted.block",
				"string.unquoted.plain",
			],
			settings: { foreground: PLAIN_TEXT },
		},
		{
			scope: ["markup.heading", "markup.bold"],
			settings: { foreground: PLAIN_TEXT, fontStyle: "bold" },
		},
		{
			scope: ["markup.italic"],
			settings: { fontStyle: "italic" },
		},
	],
};

const SHELLS = new Set([
	"sh",
	"bash",
	"shell",
	"shellscript",
	"zsh",
	"powershell",
	"ps1",
	"yaml",
	"yml",
]);
// A flag at the start of a token or after a space: `--project`, `-v`.
const FLAG = /(^|\s)(--?[A-Za-z][\w-]*)/g;
// A quoted string in a script that the grammar reads as plain text, as a YAML block's is.
const QUOTED = /()('[^']*'|"[^"]*")/g;
const QUOTED_TITLE = /\btitle\s*=\s*(?:"([^"]*)"|'([^']*)')/;

/** The `title="..."` of a code fence's meta, if it has one. */
export const titleOf = (meta) => {
	const [, double, single] = meta?.match(QUOTED_TITLE) ?? [];
	return double ?? single;
};

/** Splits a token at each match of `pattern`, the matches taking `apply`'s changes. */
const splitToken = (token, pattern, apply) => {
	const pieces = [];
	let at = 0;
	for (const match of token.content.matchAll(pattern)) {
		const start = match.index + (match[1]?.length ?? 0);
		const value = match[2] ?? match[0];
		if (start > at) {
			pieces.push({
				...token,
				content: token.content.slice(at, start),
				offset: token.offset + at,
			});
		}
		pieces.push(
			apply({ ...token, content: value, offset: token.offset + start }),
		);
		at = start + value.length;
	}
	if (pieces.length === 0) {
		return [token];
	}
	if (at < token.content.length) {
		pieces.push({
			...token,
			content: token.content.slice(at),
			offset: token.offset + at,
		});
	}
	return pieces;
};

const SAMPLE = new RegExp(SAMPLE_PROJECT.replace(/[-]/g, "\\-"), "g");

/**
 * Shiki's pass over each block: flags in shell and YAML drawn as flags, the
 * sample project's slug marked so a signed in reader's page can fill in their
 * own, and the block's language and title kept for its frame.
 */
export const docsCode = () => ({
	name: "bencher-docs-code",
	tokens(lines) {
		const flags = SHELLS.has(this.options.lang);
		const plain = (token) => token.color === PLAIN_TEXT;
		return lines.map((line) =>
			line
				.flatMap((token) =>
					flags && plain(token)
						? splitToken(token, QUOTED, (piece) => ({
								...piece,
								color: STRING_TEXT,
							}))
						: [token],
				)
				.flatMap((token) =>
					flags && plain(token)
						? splitToken(token, FLAG, (piece) => ({
								...piece,
								color: FLAG_TEXT,
							}))
						: [token],
				)
				.flatMap((token) =>
					splitToken(token, SAMPLE, (piece) => ({ ...piece, sample: true })),
				),
		);
	},
	span(node, _line, _col, _lineElement, token) {
		if (token?.content === SAMPLE_PROJECT) {
			node.properties["data-sample"] = "project";
		}
	},
	pre(node) {
		node.properties["data-lang"] = this.options.lang;
		const title = titleOf(this.options.meta?.__raw);
		if (title) {
			node.properties["data-title"] = title;
		}
	},
});
