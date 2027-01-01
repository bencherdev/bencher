import type { JSX } from "solid-js";
import { expect, vi } from "vitest";
import { page, userEvent } from "vitest/browser";
import type { JsonGitHubRepositories } from "../../types/bencher";
import { ApiError } from "../api";
import type { ProjectSteps } from "../setup/query";
import Connections, { away, hold } from "./Connections";
import type { Case, Ci, Github, Repository } from "./cardStates";
import { type Sent, bootstrapOf, fakeApi, mount } from "./testing";

export const AUTHORIZE = "https://github.example/login/oauth/authorize?state=s";
export const INSTALL =
	"https://github.example/apps/bencher/installations/new?state=s";
const URLS = { authorize: AUTHORIZE, install: INSTALL };

/** The API's paths of a project, which its requests are named by. */
export const PATH = "/v0/projects/hashbrown";
export const READS = [`${PATH}/github`, `${PATH}/ci`, `${PATH}/setup/steps`];

export const refusal = (
	message: string,
	{ status = 409, code }: { status?: number; code?: string } = {},
) =>
	new ApiError(
		status,
		status === 404 ? "not_found" : status < 500 ? "client" : "server",
		JSON.stringify({ message, ...(code ? { error_code: code } : {}) }),
	);
export const NO_APP = refusal(
	"This server has no GitHub App, so a project cannot link a GitHub repository.",
	{ status: 404, code: "github_not_configured" },
);
const FAILED = refusal("Busy", { status: 503 });

/** What the API's 3 reads answer now, or the error that they fail with. */
export interface Server {
	github: Github | Error | Promise<Github>;
	/** As the API never sends it, null too. */
	ci: Ci | Error | null;
	steps: ProjectSteps | Error | null;
	urls: typeof URLS | Error;
}

/** Keep `repositories` as the list that GitHub's answer had for the project. */
export const list = (repositories: Repository[], project = "hashbrown") =>
	hold({ project, repositories } as JsonGitHubRepositories);

/** Open Connections with an API whose reads a test can change, and wait until it has drawn them. */
export const openCard = async (
	{ github = {}, ci = {}, steps = {}, listed, opens }: Partial<Case> = {},
	{
		answer,
		manage = true,
		part = () => <Connections />,
		isDrawn = true,
		...mounting
	}: {
		/** How each change is answered, which can change what the reads say. */
		answer?: (sent: Sent, server: Server) => Promise<unknown>;
		manage?: boolean;
		/** The page, and what stands around it. */
		part?: () => JSX.Element;
		isDrawn?: boolean;
		path?: string;
		staleTime?: number;
	} = {},
) => {
	const server: Server = {
		github:
			github === "no_app" ? NO_APP : github === "failed" ? FAILED : github,
		ci: ci === "failed" ? FAILED : ci,
		steps: steps === "failed" ? FAILED : steps,
		urls: URLS,
	};
	const reads: string[] = [];
	const { api, sent } = fakeApi(
		(change) => answer?.(change, server) ?? Promise.resolve(),
		async (path) => {
			reads.push(path);
			const said = await {
				[`${PATH}/github`]: server.github,
				[`${PATH}/ci`]: server.ci,
				[`${PATH}/setup/steps`]: server.steps,
				[`${PATH}/github/urls`]: server.urls,
			}[path];
			if (said === undefined || said instanceof Error) {
				throw said ?? new Error(`No answer for ${path}`);
			}
			return { data: said, headers: new Headers() } as never;
		},
	);
	if (listed) {
		list(listed);
	}
	const left = vi.spyOn(away, "to").mockImplementation(() => {});
	const mounted = mount(part, {
		api,
		path: "/hashbrown/connections",
		bootstrap: bootstrapOf({ manage }),
		...mounting,
	});
	if (manage && isDrawn) {
		await expect
			.element(card().getByText("CI access", { exact: true }).first())
			.toBeVisible();
	}
	if (opens) {
		await userEvent.click(button(opens));
	}
	return { ...mounted, api, sent, reads, left, server };
};

export const card = () => page.getByRole("region", { name: "GitHub" });
export const button = (name: string) =>
	card().getByRole("button", { name, exact: true });
/** A row of the card, by its label. */
export const rowOf = (label: string) =>
	[...document.querySelectorAll<HTMLElement>(".formrow")].find(
		(row) => row.querySelector("dt")?.textContent === label,
	);
