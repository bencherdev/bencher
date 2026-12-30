import type {
	JsonCiAccess,
	JsonGitHubRepositories,
	JsonGitHubRepository,
	JsonNewCiAccess,
	JsonNewLinkedRepository,
	JsonProjectCi,
} from "../../types/bencher";
import type { Api } from "../api";

/** A repository that the GitHub App holds, with the grant to link it. */
export type Granted = Pick<JsonGitHubRepository, "full_name"> & {
	grant: string;
};

const path = (project: string, part: string) =>
	`/v0/projects/${encodeURIComponent(project)}/${part}`;

/** The setup's own repository in GitHub's answer, which the API knows also under a new name. */
export const ownOf = ({ repositories }: JsonGitHubRepositories) =>
	// Compared as text, so the generated enum stays out of the page.
	repositories.find(({ link }) => (link as string | undefined) === "own");

/**
 * Link the repository, and then give its jobs CI access, in one press. The API
 * refuses an old sign-in at the link, before any change, so the person signs in
 * again at most once. A refused access leaves the link, and is the answer.
 */
export const linkRepository = async (
	api: Api,
	project: string,
	{ full_name, grant }: Granted,
): Promise<{ refused?: unknown }> => {
	const link: JsonNewLinkedRepository = { grant };
	await api.send("PUT", path(project, "github"), link);
	try {
		await giveAccess(api, project, full_name);
		return {};
	} catch (refused) {
		return { refused };
	}
};

/**
 * Give the repository's jobs CI access, unless the project has one that works.
 * One that nothing has proved and no job has used takes its first job only
 * under its own name, so the repository's new name needs one of its own.
 */
export const giveAccess = async (
	api: Api,
	project: string,
	repository: string,
) => {
	const { data } = await api.get<JsonProjectCi>(path(project, "ci"));
	const { access } = data;
	const isOther =
		access !== undefined &&
		access.proven === undefined &&
		access.last_used === undefined &&
		access.repository !== repository;
	if (isOther || !isLive(access, Date.now())) {
		const created: JsonNewCiAccess = { repository };
		await api.send("PUT", path(project, "ci"), created);
	}
};

/** One that no job uses ends by its expiration, with no other sign of it. */
export const isLive = (
	access: Pick<JsonCiAccess, "ended" | "expiration"> | undefined,
	now: number,
) =>
	access !== undefined &&
	access.ended === undefined &&
	(access.expiration === undefined || Date.parse(access.expiration) > now);
