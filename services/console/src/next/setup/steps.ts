import type { SetupSteps } from "./query";

type Step = SetupSteps["steps"][number];
type StepName = Step["step"];

/** How a step's mark looks: `ask` waits for the reader, and `hold` for somebody else. */
export type Mark = "done" | "now" | "ask" | "hold" | "failed" | "todo";

export interface Row {
	step: StepName;
	name: string;
	mark: Mark;
	/** What the step is about, unless its state says it. */
	data?: string | undefined;
	state: string;
}

/** A repository by its name on the server's own GitHub, and with its host anywhere else. */
export const repositoryName = (url: string, isServerGitHub: boolean) => {
	const { host, pathname } = new URL(url);
	const path = pathname.replace(/^\/|\/$/g, "");
	return isServerGitHub ? path : `${host}/${path}`;
};

const NAMES: Record<StepName, string> = {
	approved: "Approved",
	key: "Key",
	ci_access: "CI access",
	repository_linked: "Repository linked",
	baseline: "Baseline",
	pull_request: "Pull request",
	checked: "Checked",
};

/** A step that nothing has begun yet, of a setup with no answer to draw. */
export const todoRow = (step: StepName): Row => ({
	step,
	name: NAMES[step],
	mark: "todo",
	state: "Not started",
});

/** Every step of a setup that somebody approved, with how it stands. */
export const rowsOf = ({ steps }: SetupSteps): Row[] =>
	steps.map(({ step, state }) => {
		const [mark, word] = STATES[state];
		return { step, name: NAMES[step], mark, state: word };
	});

const STATES: Record<Step["state"], [Mark, string]> = {
	todo: ["todo", "Not started"],
	active: ["now", "In progress"],
	person: ["ask", "Needs you"],
	waiting: ["hold", "Waiting"],
	failed: ["failed", "Failed"],
	done: ["done", "Done"],
};
