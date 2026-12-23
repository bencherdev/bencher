import type { APIRequestContext } from "@playwright/test";

/** A docs or learn page's path, in any locale. */
export const AGENT_PAGE = /^\/(?:[a-z]{2}\/)?(?:docs|learn)\/(?:.*\/)?$/;
/** The fields of a twin's frontmatter, in order. */
export const FRONTMATTER = [
	"title",
	"description",
	"url",
	"locale",
	"modified",
];

/** Every docs and learn page the sitemap lists, in every locale. */
export const sitemapPages = async (request: APIRequestContext) => {
	const index = await (await request.get("/sitemap-index.xml")).text();
	const pages: string[] = [];
	for (const [, sitemap] of index.matchAll(/<loc>([^<]+)<\/loc>/g)) {
		const xml = await (
			await request.get(new URL(sitemap ?? "").pathname)
		).text();
		for (const [, loc] of xml.matchAll(/<loc>([^<]+)<\/loc>/g)) {
			const path = new URL(loc ?? "").pathname;
			if (AGENT_PAGE.test(path)) {
				pages.push(path);
			}
		}
	}
	return pages;
};

/** Whether a built page only sends the reader on, with no body and no twin of its own. */
export const isRedirectPage = (html: string) =>
	/<meta\s+http-equiv="refresh"/i.test(html.slice(0, 1024));
