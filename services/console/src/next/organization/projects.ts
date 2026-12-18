import type { JsonConsoleUser, JsonProject } from "../../types/bencher";
import { organizationIn } from "./data";

/** A project in the organization's list. */
export interface ProjectRow {
	uuid: string;
	name: string;
	slug: string;
	/** When it last ran, `null` if never, and absent where the list does not know. */
	last_report?: number | null;
	/** Its active alerts and changepoints, as its Alerts badge counts them, and absent where the list does not know. */
	alerts?: number;
}

const byName = (a: ProjectRow, b: ProjectRow) => a.name.localeCompare(b.name);

/** The organization's projects in the reader's bootstrap, by name. */
export const projectRows = (
	user: JsonConsoleUser,
	organization: string,
): ProjectRow[] =>
	user.projects
		.filter((project) => project.organization === organization)
		.map(
			({
				uuid,
				name,
				slug,
				last_report,
				active_alerts,
				active_changepoints,
			}) => ({
				uuid,
				name,
				slug,
				last_report: last_report ?? null,
				alerts: active_alerts + active_changepoints,
			}),
		)
		.sort(byName);

/** The projects the organization's endpoint lists, by name. */
export const endpointRows = (projects: readonly JsonProject[]): ProjectRow[] =>
	projects.map(({ uuid, name, slug }) => ({ uuid, name, slug })).sort(byName);

/**
 * Where the list's rows come from, once the bootstrap has loaded: the
 * bootstrap for one of the reader's organizations, the endpoint for another,
 * which a server admin may read.
 */
export const projectSource = (
	user: JsonConsoleUser | undefined,
	key: string,
):
	| { from: "bootstrap"; rows: ProjectRow[] }
	| { from: "endpoint" }
	| undefined => {
	if (!user) {
		return undefined;
	}
	const organization = organizationIn(user, key);
	return organization
		? { from: "bootstrap", rows: projectRows(user, organization.uuid) }
		: { from: "endpoint" };
};
