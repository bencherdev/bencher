import { projectPath } from "../../../next/paths";
import type {
	JsonConsoleUser,
	JsonConsoleUserProject,
} from "../../../types/bencher";

/** Where `/console` sends a signed in reader. */
export type ConsoleDestination =
	| { kind: "project"; path: string }
	| { kind: "organization"; slug: string }
	| { kind: "organizations" }
	| { kind: "setup" };

export const consoleDestination = (
	reader: Pick<JsonConsoleUser, "organizations" | "projects">,
	cachedOrganization: undefined | string,
	plan: boolean,
): ConsoleDestination => {
	const [main] = [...reader.projects].sort(newestFirst);
	if (!plan && main) {
		return { kind: "project", path: projectPath(main.slug) };
	}
	const [organization, ...others] = reader.organizations;
	if (!(plan && organization)) {
		return { kind: "setup" };
	}
	// The organization that the plan is for.
	if (cachedOrganization) {
		return { kind: "organization", slug: cachedOrganization };
	}
	return others.length > 0
		? { kind: "organizations" }
		: { kind: "organization", slug: organization.slug };
};

// As the switcher orders them: the newest run first, then by name.
const newestFirst = (a: JsonConsoleUserProject, b: JsonConsoleUserProject) =>
	(b.last_report ?? 0) - (a.last_report ?? 0) || a.name.localeCompare(b.name);
