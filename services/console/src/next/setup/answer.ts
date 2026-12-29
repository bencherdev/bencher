import { createSignal } from "solid-js";
import type { SetupSteps } from "./query";
import type { Answer } from "./steps";

interface Kept {
	project: string;
	answer: Answer;
	/** The link's step as the page first read it after the answer. */
	step?: string;
}

// It names what one person can see on GitHub, so it lives in memory alone and a reload drops it.
const [kept, setKept] = createSignal<Kept>();

/** Keep what GitHub answered for the project's setup, or forget it. */
export const keepAnswer = (project: string, answer: Answer | undefined) =>
	setKept(answer && { project, answer });

/** GitHub's answer for the project, while its link's step stays as it was. */
export const answerFor = (project: string) => {
	const now = kept();
	return now?.project === project ? now.answer : undefined;
};

/** Forget the answer once the link's step reads another state or reason than it did. */
export const compareAnswer = (project: string, { steps }: SetupSteps) => {
	const link = steps.find(({ step }) => step === "repository_linked");
	const step = `${link?.state} ${link?.reason}`;
	setKept((now) =>
		now?.project !== project || now.step === step
			? now
			: now.step === undefined
				? { ...now, step }
				: undefined,
	);
};
