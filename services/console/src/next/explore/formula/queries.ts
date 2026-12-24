import type { JsonConsoleMeasures } from "../../../types/bencher";
import type { Api } from "../../api";
import type { Measure } from "./names";

// The API's largest page.
const PAGE = 255;

/** A project's every measure, the most recently reported first, then its archived ones, which a saved formula may still read. */
export const measuresQuery = (api: Api, slug: string) => ({
	queryKey: ["console", "every-measure", slug],
	queryFn: async (): Promise<Measure[]> => {
		const measures: Measure[] = [];
		for (const archived of [false, true]) {
			for (let page = 1, read = 0, total = 1; read < total; page++) {
				const { data } = await api.get<JsonConsoleMeasures>(
					`/v0/console/projects/${encodeURIComponent(slug)}/measures?per_page=${PAGE}&page=${page}&sort=last_used${archived ? "&archived=true" : ""}`,
				);
				measures.push(
					...data.measures.map(({ uuid, name, slug, units }) => ({
						uuid,
						name,
						slug,
						units,
						...(archived && { archived }),
					})),
				);
				read += data.measures.length;
				// A page with none ends the list, whatever the total says.
				total = data.measures.length === 0 ? 0 : data.total;
			}
		}
		return measures;
	},
});
