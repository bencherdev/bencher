import type {
	JsonGitHubLinkUrls,
	JsonNewCiAccess,
	JsonUpdateProjectSetup,
} from "../../types/bencher";
import type { Api } from "../api";
import { keepAnswer } from "./answer";
import { away, startTrip, takeLeft } from "./left";
import { type SetupSteps, projectPath, setupPath } from "./query";
import { ownName } from "./steps";

/** The repository that a press gives CI access, by the name that its row shows. */
export const repositoryOf = (setup: SetupSteps) =>
	setup.ci.repository ?? ownName(setup) ?? "";

export const grantAccess = (api: Api, slug: string, setup: SetupSteps) => {
	const access: JsonNewCiAccess = { repository: repositoryOf(setup) };
	return api.send("PUT", `${projectPath(slug)}/ci`, access);
};

/** Leave for GitHub, unless the reader has left the page meanwhile. */
export const leaveForGitHub = async (
	api: Api,
	slug: string,
	to: keyof JsonGitHubLinkUrls,
	isLeft: () => boolean,
) => {
	const url = await startTrip(api, slug, to);
	if (isLeft()) {
		takeLeft();
		return;
	}
	keepAnswer(slug, undefined);
	away.to(url);
};

/** Close the steps for everybody, or open them again. */
export const closeSetup = (api: Api, slug: string, closed: boolean) => {
	const update: JsonUpdateProjectSetup = { closed };
	return api.send("PATCH", setupPath(slug), update);
};
