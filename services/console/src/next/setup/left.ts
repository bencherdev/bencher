import type { JsonGitHubLinkUrls } from "../../types/bencher";
import type { Api } from "../api";

/** The state that the last trip to GitHub left with, since GitHub names none after some answers. */
export const LEFT_KEY = "BENCHER_GITHUB_STATE";

/** Where a trip leaves for GitHub. */
export const away = { to: (url: string) => location.assign(url) };

/** The page of GitHub that a setup's link starts at, whose state this tab keeps until it is back. */
export const startTrip = async (
	api: Pick<Api, "get">,
	project: string,
	page: keyof JsonGitHubLinkUrls,
) => {
	const { data } = await api.get<JsonGitHubLinkUrls>(
		`/v0/projects/${encodeURIComponent(project)}/github/urls?setup=true`,
	);
	const state = new URL(data[page]).searchParams.get("state");
	try {
		sessionStorage.setItem(LEFT_KEY, state ?? "");
	} catch {
		// A browser that keeps nothing needs GitHub to send the state back.
	}
	return data[page];
};

/** The state that this tab left with, once. */
export const takeLeft = () => {
	try {
		const state = sessionStorage.getItem(LEFT_KEY);
		sessionStorage.removeItem(LEFT_KEY);
		return state || undefined;
	} catch {
		return undefined;
	}
};
