import Segmented from "@bencherdev/ui/Segmented";
import { type JSX, Show } from "solid-js";
import type { ExploreQuery } from "../query/query";
import CustomRange from "./CustomRange";
import { LINE_CAP, lineCapWarning, measuresLayout } from "./layout";
import { PRESETS, type WindowChoice, pickWindow, windowChoice } from "./window";
import { formatCount } from "../plot/count";
import PointsControl from "../plot/PointsControl";

const X_AXES = [
	{ value: "date", label: "Report date" },
	{ value: "version", label: "Version" },
] as const;
const Y_SCALES = [
	{ value: "auto", label: "Auto" },
	{ value: "linear", label: "Linear" },
	{ value: "log", label: "Log" },
] as const;
const WINDOWS: { value: WindowChoice; label: string }[] = [
	...PRESETS.map(({ value }) => ({ value, label: value })),
	{ value: "custom", label: "Custom" },
];
const LAYOUTS = [
	{ value: "dual", label: "Dual axis" },
	{ value: "stacked", label: "Stacked" },
] as const;

/** The x axis, the y scale, the points, the window, and the layout once two or more measures are chosen. */
const Controls = (props: {
	query: ExploreQuery;
	/** The lines the query names, from the plot's last answer. */
	total: number | undefined;
	/** Whether the query may name more lines than `total`. */
	more?: boolean | undefined;
	/** The lines a link chose that the plot drew, while it drew fewer than all of them. */
	chosen?: { drew: number; of: number } | undefined;
	/** A formula is typed under this, so the layout holds its place. */
	steady?: boolean | undefined;
	now: () => number;
	onQuery: (query: ExploreQuery) => void;
	/** For a reader who has no custom window: the presets end now. */
	presetsOnly?: boolean;
	/** What ends the row. */
	children?: JSX.Element;
}) => {
	const layout = () =>
		measuresLayout(props.query.measures.length, props.query.layout);
	const cap = () =>
		props.chosen
			? "over"
			: props.total === undefined
				? undefined
				: props.more
					? "over"
					: lineCapWarning(props.total);
	const set = (change: Partial<ExploreQuery>) =>
		props.onQuery({ ...props.query, ...change });
	const pick = (choice: WindowChoice) => {
		const { end: _end, ...unended } = props.query.window;
		set({
			window: pickWindow(
				props.presetsOnly ? unended : props.query.window,
				choice,
				props.now(),
			),
		});
	};
	return (
		<>
			<div class="ex-ctl">
				<Pair label="X axis">
					<Segmented
						name="explore-x"
						aria-label="X axis"
						options={X_AXES}
						value={props.query.xAxis}
						onChange={(xAxis) => set({ xAxis })}
					/>
				</Pair>
				<Pair label="Y scale">
					<Segmented
						name="explore-y"
						aria-label="Y scale"
						options={Y_SCALES}
						value={props.query.yScale}
						onChange={(yScale) => set({ yScale })}
					/>
				</Pair>
				<PointsControl
					value={props.query.points}
					onChange={(points) => set({ points })}
				/>
				<Pair label="Window">
					<Segmented
						name="explore-window"
						aria-label="Window"
						options={props.presetsOnly ? WINDOWS.slice(0, -1) : WINDOWS}
						value={
							props.presetsOnly && props.query.window.end !== undefined
								? undefined
								: windowChoice(props.query.window)
						}
						onChange={pick}
					/>
				</Pair>
				<Show when={"start" in props.query.window && props.query.window}>
					{(window) => (
						<CustomRange
							window={window()}
							now={props.now()}
							onWindow={(next) => set({ window: next })}
						/>
					)}
				</Show>
				<Show when={props.steady || layout().control === "choice"}>
					<Pair label="Measures" control={layout().control}>
						<Segmented
							name="explore-layout"
							aria-label="Measures layout"
							options={LAYOUTS}
							value={layout().layout}
							onChange={(next) => set({ layout: next })}
						/>
					</Pair>
				</Show>
				{props.children}
			</div>
			<Show when={cap()}>
				<p class="ex-cap" role="status">
					<svg
						viewBox="0 0 24 24"
						width="16"
						height="16"
						fill="none"
						stroke="currentColor"
						stroke-width="2"
						stroke-linecap="round"
						stroke-linejoin="round"
						aria-hidden="true"
					>
						<path d="M12 4l9 16H3z" />
						<path d="M12 10v4M12 17v.5" />
					</svg>
					<b>
						{props.chosen
							? `${formatCount(props.chosen.drew)} of ${formatCount(props.chosen.of)} lines`
							: cap() === "over"
								? `${formatCount(Math.min(props.total ?? 0, LINE_CAP))} of ${formatCount(props.total)}${props.more ? "+" : ""} lines`
								: `${formatCount(props.total)} of ${LINE_CAP} lines`}
					</b>
				</p>
			</Show>
		</>
	);
};

export default Controls;

/** A control beside its label, which wrap together. */
const Pair = (props: {
	label: string;
	/** Whether the reader may pick, for the layout. */
	control?: string;
	children: JSX.Element;
}) => (
	<span class="ex-pair" data-control={props.control}>
		<span class="eyebrow" aria-hidden="true">
			{props.label}
		</span>
		{props.children}
	</span>
);
