import { focusManager } from "@tanstack/solid-query";
import {
	createEffect,
	createMemo,
	createSignal,
	on,
	onCleanup,
} from "solid-js";
import type {
	JsonConsoleOrganization,
	JsonProjectSetup,
	JsonProjectSteps,
} from "../../types/bencher";
import type { Api } from "../api";
import { useQueryResult } from "../query";

/**
 * An answer with its enums as the words they are: importing one would put the
 * types that every page shares in this page's code.
 */
export type Plain<T> = T extends string
	? `${T}`
	: T extends readonly (infer Item)[]
		? Plain<Item>[]
		: T extends object
			? { [Key in keyof T]: Plain<T[Key]> }
			: T;

export type ProjectSteps = Plain<JsonProjectSteps>;
export type SetupSteps = NonNullable<ProjectSteps["setup"]>;

export const projectPath = (project: string) =>
	`/v0/projects/${encodeURIComponent(project)}`;
export const setupPath = (project: string) => `${projectPath(project)}/setup`;

/** How often the page asks again, as the console does while it shows a job that runs. */
export const POLL = 5_000;
/** The same once nothing has changed for a while. */
export const SLOW_POLL = 30_000;
const LULL = 10 * 60_000;

/** Whether something can still change that nobody presses here for. */
const isOpen = ({ setup }: ProjectSteps) =>
	setup?.closed === undefined && setup?.checked === undefined;

/** How far a project's setup has come, asked again while it is open. The cache never stores it. */
export const stepsQuery = (api: Api, project: string, poll = POLL) => ({
	queryKey: ["console", "setup-steps", project],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(await api.get<ProjectSteps>(`${setupPath(project)}/steps`, signal)).data,
	refetchInterval: ({
		state,
	}: {
		state: { data: ProjectSteps | undefined };
	}) =>
		state.data !== undefined && isOpen(state.data) ? poll : (false as const),
	meta: { unfinished: () => true },
});

/**
 * The steps as a page follows them, and how often it asks. All sessions of a
 * person share 1 limit on requests, which a page that somebody leaves open for a
 * day must not use up. So it asks less once nothing has changed for 10 minutes,
 * until the next change, click, or return to the tab.
 */
export const useSteps = (
	api: Api,
	project: () => string,
	options: () => { enabled?: boolean; refetchOnMount?: "always" },
) => {
	const [isSlow, setSlow] = createSignal(false);
	const poll = () => (isSlow() ? SLOW_POLL : POLL);
	const steps = useQueryResult(() => ({
		...stepsQuery(api, project(), poll()),
		...options(),
	}));
	let lull: ReturnType<typeof setTimeout> | undefined;
	const hurry = () => {
		clearTimeout(lull);
		setSlow(false);
		lull = setTimeout(() => setSlow(true), LULL);
	};
	// Each answer has the server's time, which is no change.
	const said = createMemo(() =>
		JSON.stringify({ ...steps().data?.setup, now: undefined }),
	);
	createEffect(on(said, hurry));
	document.addEventListener("click", hurry);
	onCleanup(focusManager.subscribe(hurry));
	onCleanup(() => {
		clearTimeout(lull);
		document.removeEventListener("click", hurry);
	});
	return { steps, poll };
};

/** What a project can run on, read once for each load of the page. */
export const setupQuery = (api: Api, project: string) => ({
	queryKey: ["console", "setup", project],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(await api.get<JsonProjectSetup>(setupPath(project), signal)).data,
	staleTime: Number.POSITIVE_INFINITY,
	meta: { unfinished: () => true },
});

// Members has these too, in a module that would leave its chunk if this page shared it.
export const organizationPath = ({ uuid }: JsonConsoleOrganization) =>
	`/v0/organizations/${uuid}`;
/** Whether the reader may invite somebody to the organization. */
export const mayInviteQuery = (
	api: Api,
	organization: JsonConsoleOrganization,
) => ({
	queryKey: ["organization", organization.uuid, "may-invite"],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(
			await api.get<{ allowed: boolean }>(
				`${organizationPath(organization)}/allowed/create_role`,
				signal,
			)
		).data.allowed,
});
