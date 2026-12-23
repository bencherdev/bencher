/**
 * A page's HTML with each inline flag, such as `--threshold-metric`, kept on
 * one line: a browser may break a line after its hyphens, and a reader then
 * sees 2 words where the command takes 1.
 */
export const wholeFlags = (html: string): string =>
	html.replace(/<code>(?=--[^\s<]+<\/code>)/g, '<code class="dz-flagname">');

/** Where Bencher Cloud serves what a self-hosted install does not. */
export const BENCHER_CLOUD = "https://bencher.dev";

/**
 * A page's HTML for Bencher Self-Hosted, which serves the docs and not the
 * learn posts, the pricing, or Bencher Cloud's public plots: a link to one of
 * them goes to Bencher Cloud.
 */
export const cloudLinks = (html: string): string =>
	html.replace(
		/(<a\b[^>]*\bhref=")(?=\/(?:[a-z]{2}\/)?(?:learn|author|pricing|explore|perf)(?:[/?#"]))/g,
		`$1${BENCHER_CLOUD}`,
	);

/**
 * A page's HTML with 1 heading for each id. A page of several commands repeats
 * a heading, such as Options or `--help`, under each one: the first keeps its
 * id, so that a link to it holds, and a later one takes its own section's id
 * before its own.
 */
export const uniqueHeadings = (html: string): string => {
	const taken = new Set<string>();
	/** The id of the last heading at each level. */
	const above: (string | undefined)[] = [];
	return html.replace(
		/<h([2-6])\b([^>]*?)\bid="([^"]+)"([^>]*)>(.*?)<\/h\1>/gs,
		(heading, depth, before, id, after, inside) => {
			const level = Number(depth);
			const sections = above.slice(0, level).filter(Boolean).reverse();
			let unique = id;
			for (const section of sections) {
				if (!taken.has(unique)) {
					break;
				}
				unique = `${section}-${id.replace(/^-+/, "")}`;
			}
			for (let copy = 2; taken.has(unique); copy += 1) {
				unique = `${id}-${copy}`;
			}
			taken.add(unique);
			above.length = level;
			above[level] = unique;
			return unique === id
				? heading
				: `<h${level}${before}id="${unique}"${after}>${inside.replaceAll(`href="#${id}"`, `href="#${unique}"`)}</h${level}>`;
		},
	);
};
