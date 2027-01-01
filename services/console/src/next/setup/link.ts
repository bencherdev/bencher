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

/** The repository that was approved, if GitHub's answer has the grant to link it. */
export const grantedOf = (
	{ repositories }: JsonGitHubRepositories,
	approved: string | undefined,
): Granted | undefined => {
	const key = approved?.toLowerCase();
	for (const { full_name, installation_url, grant } of repositories) {
		const { origin } = new URL(installation_url);
		if (grant && `${origin}/${full_name}`.toLowerCase() === key) {
			return { full_name, grant };
		}
	}
	return undefined;
};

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

/** Give the repository's jobs CI access, unless the project has one that works. */
export const giveAccess = async (
	api: Api,
	project: string,
	repository: string,
) => {
	const { data } = await api.get<JsonProjectCi>(path(project, "ci"));
	if (!isLive(data.access, Date.now())) {
		const access: JsonNewCiAccess = { repository };
		await api.send("PUT", path(project, "ci"), access);
	}
};

/** One that no job uses ends by its expiration, with no other sign of it. */
const isLive = (access: JsonCiAccess | undefined, now: number) =>
	access !== undefined &&
	access.ended === undefined &&
	(access.expiration === undefined || Date.parse(access.expiration) > now);
