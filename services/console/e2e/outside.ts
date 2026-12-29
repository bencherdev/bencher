const SITE = "https://bencher.dev";

/**
 * Google changes this script as it likes, so no hash fits it for long. No page holds another one:
 * Cloudflare changes Turnstile's too, but an auth page's own script adds that one.
 */
const CHANGES = "https://www.googletagmanager.com/gtag/js?";

/** The value of a tag's attribute, in any of the ways that HTML has to quote it. */
const attribute = (tag: string, name: string) => {
	const [, double, single, bare] =
		new RegExp(
			`\\s${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s"'>]+))`,
			"i",
		).exec(tag) ?? [];
	return double ?? single ?? bare;
};

const loads = (tag: string) =>
	/^<script/i.test(tag) ||
	/(?:^|\s)(?:stylesheet|modulepreload)(?:\s|$)/i.test(
		attribute(tag, "rel") ?? "",
	) ||
	/^(?:script|style)$/i.test(attribute(tag, "as") ?? "");

/**
 * Whether the browser checks what the tag loads. Without `crossorigin` it cannot
 * read a file of another origin, and refuses one that has a hash.
 */
const checked = (tag: string) =>
	/^sha(?:256|384|512)-/.test(attribute(tag, "integrity") ?? "") &&
	/\scrossorigin[\s=>]/i.test(tag);

/** Each tag of a page that loads a script or a stylesheet of another origin unchecked. */
export const unchecked = (html: string) =>
	(html.match(/<(?:script|link)\b(?:"[^"]*"|'[^']*'|[^"'>])*>/gi) ?? []).filter(
		(tag) => {
			const url = attribute(tag, "src") ?? attribute(tag, "href");
			return (
				url !== undefined &&
				loads(tag) &&
				new URL(url, SITE).origin !== SITE &&
				!url.startsWith(CHANGES) &&
				!checked(tag)
			);
		},
	);
