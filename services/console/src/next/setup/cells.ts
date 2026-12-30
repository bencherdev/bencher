import type { SetupSteps } from "./query";
import {
	type Action,
	LINKS,
	type LinkReason,
	type Mark,
	PILLS,
	type State,
	type Step,
	type StepName,
	type View,
	alertsOf,
	docsOf,
	quiet,
	rowsOf,
	setupPagePath,
} from "./steps";

/** A step in the row above the runs, which has room for a few words. */
export interface Cell {
	step: StepName;
	name: string;
	mark: Mark;
	text: string;
}

/** The row above the runs: every step, the one that it is about, and that one's first action. */
export interface Strip {
	cells: Cell[];
	/** Where the current step is among the cells. */
	current: number;
	action?: Action | undefined;
	primary: boolean;
}

export const stripOf = (setup: SetupSteps, view: View): Strip => {
	const rows = rowsOf(setup, view);
	const current = currentOf(setup, view.acts);
	const step = setup.steps[current];
	const [action] = view.acts
		? step?.state === "failed"
			? [{ label: "Docs", href: docsOf(step.error) }]
			: ((setup.checked
					? rows.find(({ step }) => step === "pull_request")
					: rows[current]
				)?.actions ?? [])
		: [];
	const mark = rows[current]?.mark;
	return {
		cells: rows.map(({ step, name, mark, state }, index) => ({
			step,
			name,
			mark,
			text: wordsOf(setup, setup.steps[index], state, view),
		})),
		current,
		action: action && onItsPage(action, view.slug),
		primary: setup.checked !== undefined || mark === "ask",
	};
};

/**
 * The action as this row has it: the setup page shows a new key once, asks before it
 * revokes one, and names the repository that it gives CI access.
 */
const onItsPage = (action: Action, slug: string): Action =>
	"press" in action && ["key", "revoke", "grant"].includes(action.press)
		? { label: action.label, href: setupPagePath(slug) }
		: action;

/** The step that a reader looks for first: one that failed, then one that waits for them, for somebody else, or for a job. */
const currentOf = ({ steps, checked }: SetupSteps, acts: boolean) => {
	const at = (is: (step: Step) => boolean) => steps.findIndex(is);
	if (checked !== undefined) {
		return at(({ step }) => step === "checked");
	}
	for (const next of ["failed", "person", "waiting", "active"] as const) {
		const index = at(({ state }) => state === next);
		if (index >= 0 && (acts || next !== "person")) {
			return index;
		}
	}
	return Math.max(
		0,
		at(({ state }) => state === "todo"),
	);
};

const wordsOf = (
	setup: SetupSteps,
	step: Step | undefined,
	state: State,
	view: View,
) => {
	if (step?.state === "failed") {
		// A reader who cannot manage the project gets no code of a refused request.
		return (
			quiet(setup, view)?.text ??
			step.error ??
			(step.reason === "no_results" ? "No results" : PILLS.failed)
		);
	}
	if (step?.reason && step.reason in LINKS) {
		return LINKS[step.reason as LinkReason];
	}
	const alerts = step?.step === "checked" ? (step.run?.alerts ?? 0) : 0;
	if (alerts > 0) {
		return alertsOf(alerts);
	}
	switch (state.kind) {
		case "text":
			return state.text;
		case "token":
			return `${state.text}${state.holder ?? ""}`;
		case "pill":
			return `${PILLS[state.status]} ${state.time ?? ""}`.trim();
	}
};
