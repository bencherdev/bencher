// Markdown pipeline helpers for `astro.config.mjs`.
// This file is plain ESM so the config can import it directly, with no build step.
import { fileURLToPath } from "node:url";
import { defineHastPlugin } from "satteri";

/** The component that draws a label in the page's locale, which each MDX file imports. */
const LABEL = "__DocsLabel";
const LABEL_SOURCE = fileURLToPath(
	new URL("./src/next/docs/DocsLabel.astro", import.meta.url),
);
// A Markdown file cannot import it, so its labels are English.
const ANCHOR_LABEL = "Link to this section";

/** A label in the page's locale in MDX, or in English in plain Markdown. */
export const docsLabel = (ctx, name, english) =>
	ctx.sourceFormat === "mdx"
		? {
				type: "mdxJsxTextElement",
				name: LABEL,
				attributes: [{ type: "mdxJsxAttribute", name: "name", value: name }],
				children: [],
			}
		: { type: "text", value: english };

const HEADINGS = ["h1", "h2", "h3", "h4", "h5", "h6"];

/** The link glyph, as `src/next/docs/Glyph.astro` draws it. */
const LINK_GLYPH = () => ({
	type: "element",
	tagName: "svg",
	properties: {
		className: ["ui-icon"],
		viewBox: "0 0 24 24",
		width: "1em",
		height: "1em",
		fill: "none",
		stroke: "currentColor",
		strokeWidth: "2",
		strokeLinecap: "round",
		strokeLinejoin: "round",
		ariaHidden: "true",
	},
	children: [
		{
			type: "element",
			tagName: "path",
			properties: {
				d: "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1",
			},
			children: [],
		},
	],
});

// Append a self link to every heading, keyed off the `id` that
// `satteriHeadingIdsPlugin()` has already assigned: the docs' link glyph,
// drawn on the text's color.
export const headingAutolink = () =>
	defineHastPlugin({
		name: "heading-autolink",
		// Each MDX file imports the label component its anchors and code blocks draw.
		before(root, ctx) {
			if (ctx.sourceFormat === "mdx") {
				ctx.prependChild(root, {
					type: "mdxjsEsm",
					value: `import ${LABEL} from ${JSON.stringify(LABEL_SOURCE)};`,
				});
			}
		},
		element: {
			filter: HEADINGS,
			visit(node, ctx) {
				const id = node.properties?.id;
				if (typeof id !== "string" || id.length === 0) {
					return;
				}
				ctx.appendChild(node, {
					type: "element",
					tagName: "a",
					properties: {
						className: ["anchor"],
						href: `#${id}`,
					},
					children: [
						LINK_GLYPH(),
						{
							type: "element",
							tagName: "span",
							properties: { className: ["sr-only"] },
							children: [docsLabel(ctx, "anchor", ANCHOR_LABEL)],
						},
					],
				});
			},
		},
	});
