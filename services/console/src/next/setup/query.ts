import type { JsonProjectSteps } from "../../types/bencher";
import type { Api } from "../api";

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

/** How often the page asks again, as the console does while it shows a job that runs. */
export const POLL = 5_000;

/** Whether something can still change that nobody presses here for. */
const isOpen = ({ setup }: ProjectSteps) =>
	setup?.closed === undefined && setup?.checked === undefined;

/** How far a project's setup has come, asked again while it is open. The cache never stores it. */
export const stepsQuery = (api: Api, project: string) => ({
	queryKey: ["console", "setup-steps", project],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(
			await api.get<ProjectSteps>(
				`/v0/projects/${encodeURIComponent(project)}/setup/steps`,
				signal,
			)
		).data,
	refetchInterval: ({
		state,
	}: {
		state: { data: ProjectSteps | undefined };
	}) =>
		state.data !== undefined && isOpen(state.data) ? POLL : (false as const),
	meta: { unfinished: () => true },
});
