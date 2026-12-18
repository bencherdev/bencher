import type { APIRoute } from "astro";
import { search } from "../../next/docs/search/endpoint";

export const prerender = false;

export const GET: APIRoute = async ({ request, url }) => {
	const { status, headers, body } = await search(
		url,
		request.headers.get("Accept"),
	);
	return new Response(body, { status, headers });
};
