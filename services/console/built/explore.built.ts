import { expect, test } from "vitest";
import { read } from "./site";

const EXPLORE = "https://bencher.dev/explore/";

// Kills an Explore page that search engines do not find, or find at 2 addresses.
test("Explore is in the sitemap, at its canonical URL", () => {
	expect(read("/explore/")).toContain(
		`<link rel="canonical" href="${EXPLORE}"`,
	);
	const locs = (path: string) =>
		[...(read(path) ?? "").matchAll(/<loc>([^<]+)<\/loc>/g)].map(
			([, loc]) => loc ?? "",
		);
	expect(
		locs("/sitemap-index.xml")
			.flatMap((sitemap) => locs(new URL(sitemap).pathname))
			.filter((loc) => loc.includes("/explore")),
	).toEqual([EXPLORE]);
});
