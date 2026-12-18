import type { JsonProject } from "../../types/bencher";
import type { Api } from "../api";

// The API's largest page.
const PAGE = 255;

/**
 * The projects the API counts, else the page's own, as the list code reads
 * them; read here so the delete dialog carries none of that code.
 */
const totalOf = (headers: Headers, rows: readonly unknown[]) => {
	const total = Number(headers.get("X-Total-Count"));
	return headers.has("X-Total-Count") && Number.isFinite(total)
		? total
		: rows.length;
};

/** Every project the organization holds, a page at a time. */
export const organizationProjectsQuery = (api: Api, organization: string) => ({
	queryKey: ["organization", organization, "projects"],
	queryFn: async ({ signal }: { signal: AbortSignal }) => {
		const projects: JsonProject[] = [];
		for (let page = 1; ; page++) {
			const { data, headers } = await api.get<JsonProject[]>(
				`/v0/organizations/${encodeURIComponent(organization)}/projects?per_page=${PAGE}&page=${page}`,
				signal,
			);
			projects.push(...data);
			if (data.length < PAGE || projects.length >= totalOf(headers, data)) {
				return projects;
			}
		}
	},
});
