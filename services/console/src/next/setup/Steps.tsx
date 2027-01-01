import Icon from "@bencherdev/ui/Icon";
import { For, type JSX, Show } from "solid-js";
import type { Mark, Row } from "./steps";

/** A setup's steps, each in a row. No state moves another row. */
const Steps = (props: { rows: Row[] }) => (
	<ol class="su-steps">
		<For each={props.rows}>
			{(row) => (
				<li class="su-step" data-state={row.mark}>
					<StepMark mark={row.mark} />
					<span class="su-name">{row.name}</span>
					<span class="su-meta">
						<Show when={row.data}>
							{(data) => (
								// A row cuts a long name, whose title has it whole.
								<span class="su-data" title={data()}>
									{data()}
								</span>
							)}
						</Show>
						<span class="su-state">{row.state}</span>
					</span>
				</li>
			)}
		</For>
	</ol>
);

export default Steps;

const MARKS: Record<Mark, { glyph: () => JSX.Element; word: string }> = {
	done: { glyph: () => <Icon name="check" />, word: "Done" },
	now: { glyph: () => <Pulse />, word: "In progress" },
	ask: { glyph: () => <span class="su-square" />, word: "Needs you" },
	hold: {
		glyph: () => <span class="rn-ring" aria-hidden="true" />,
		word: "Waiting",
	},
	failed: { glyph: () => <Icon name="warning" />, word: "Failed" },
	todo: { glyph: () => null, word: "Not started" },
};

export const Pulse = () => <span class="rn-pulse" aria-hidden="true" />;

const StepMark = (props: { mark: Mark }) => (
	<span class="su-mark" data-state={props.mark}>
		{MARKS[props.mark].glyph()}
		{/* The row of a step that has not started says so itself. */}
		<Show when={props.mark !== "todo"}>
			<span class="sr-only">{MARKS[props.mark].word}</span>
		</Show>
	</span>
);
