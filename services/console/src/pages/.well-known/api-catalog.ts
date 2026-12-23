import type { APIRoute } from "astro";
import { BENCHER_API_URL } from "astro:env/server";
import { API_CATALOG_TYPE, apiCatalog } from "../../next/docs/catalog";
import { hitOrigin } from "../../next/docs/search/origin";

export const prerender = false;

// RFC 9727: the catalog names itself in a Link header, on GET and on HEAD.
const HEADERS = {
	"Content-Type": API_CATALOG_TYPE,
	Link: '</.well-known/api-catalog>; rel="api-catalog"',
};

export const GET: APIRoute = ({ url }) =>
	new Response(
		JSON.stringify(
			apiCatalog({ origin: hitOrigin(url), api: BENCHER_API_URL }),
		),
		{ headers: HEADERS },
	);

export const HEAD: APIRoute = () => new Response(null, { headers: HEADERS });
