import { projectPath } from "../paths";

/** The Alerts tab's list of changepoints, beside its boundary limits. */
export const changepointsPath = (slug: string) =>
	`${projectPath(slug, "alerts")}/changepoints`;

export const changepointPath = (slug: string, changepoint: string) =>
	`${changepointsPath(slug)}/${changepoint}`;
