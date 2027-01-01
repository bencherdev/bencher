import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import Icon from "@bencherdev/ui/Icon";
import {
	For,
	Index,
	type JSX,
	Match,
	Show,
	Switch,
	createMemo,
} from "solid-js";
import type { Action, Mark, Part, Press, Row, State } from "./steps";

/** A setup's steps, each in a row with its action. No state moves another row. */
const Steps = (props: {
	rows: Row[];
	/** The step whose action is the page's one primary action. */
	primary?: Row["step"] | undefined;
	busy?: boolean;
	onPress?: (press: Press, button: HTMLButtonElement) => void;
}) => (
	<ol class="su-steps">
		{/* By name, so that an answer or a second that passes leaves each row, and its focus, in place. */}
		<For each={props.rows.map(({ step }) => step)}>
			{(step) => {
				const row = createMemo<Row | undefined>(
					(last) => props.rows.find((row) => row.step === step) ?? last,
				);
				return (
					<Show when={row()}>
						{(row) => (
							<li
								class="su-step"
								data-state={row().mark}
								data-whole={row().whole ? "" : undefined}
							>
								<StepMark mark={row().mark} />
								<span class="su-name">{row().name}</span>
								<span class="su-meta">
									<Show when={row().data.length > 0}>
										<Data parts={row().data} whole={row().whole ?? false} />
									</Show>
									<span class="su-state">
										<StepState state={row().state} />
									</span>
								</span>
								<Show when={row().actions.length > 0}>
									<span
										class="su-act"
										data-two={row().actions.length > 1 ? "" : undefined}
									>
										<Index each={row().actions}>
											{(action, index) => (
												<StepAction
													action={action()}
													primary={step === props.primary && index === 0}
													busy={props.busy ?? false}
													onPress={props.onPress}
												/>
											)}
										</Index>
									</span>
								</Show>
							</li>
						)}
					</Show>
				);
			}}
		</For>
	</ol>
);

export default Steps;

const MARKS: Record<Mark, { glyph: () => JSX.Element; word: string }> = {
	done: { glyph: () => <Icon name="check" />, word: "Done" },
	now: { glyph: () => <Pulse />, word: "In progress" },
	ask: { glyph: () => <span class="su-square" />, word: "Needs you" },
	hold: { glyph: () => <Ring />, word: "Waiting" },
	failed: { glyph: () => <Icon name="warning" />, word: "Failed" },
	alert: { glyph: () => <Icon name="alerts" />, word: "Alert" },
	todo: { glyph: () => null, word: "Not started" },
};

export const Pulse = () => <span class="rn-pulse" aria-hidden="true" />;
export const Ring = () => <span class="rn-ring" aria-hidden="true" />;

const StepMark = (props: { mark: Mark }) => (
	<span class="su-mark" data-state={props.mark}>
		{MARKS[props.mark].glyph()}
		{/* The row of a step that has not started says so itself. */}
		<Show when={props.mark !== "todo"}>
			<span class="sr-only">{MARKS[props.mark].word}</span>
		</Show>
	</span>
);

const Data = (props: { parts: Part[]; whole: boolean }) => (
	<span
		class="su-data"
		// A row cuts a long name, whose title has it whole.
		title={
			hasLink(props.parts)
				? undefined
				: props.parts.map(({ text }) => text).join(" · ")
		}
	>
		<Index each={props.parts}>
			{(part, index) => (
				<>
					{index > 0 ? " · " : ""}
					<Show
						when={part().href}
						fallback={
							props.whole ? (
								<Broken name={part().text} />
							) : (
								<PartText part={part()} cut={hasLink(props.parts)} />
							)
						}
					>
						{(href) => (
							<a href={href()} rel={isExternal(href()) ? REL : undefined}>
								<PartText part={part()} />
							</a>
						)}
					</Show>
				</>
			)}
		</Index>
	</span>
);
const hasLink = (parts: Part[]) => parts.some(({ href }) => href);
const REL = "noopener noreferrer";
const isExternal = (href: string) => /^https?:/.test(href);

/** A part's text, with the Runs list's own mark when it counts active alerts. */
const PartText = (props: {
	part: Part;
	/** Whether a link beside it has the room first. */
	cut?: boolean;
}) => (
	<Switch fallback={props.part.text}>
		<Match when={props.part.alerts}>
			<span class="reports-active">
				<span class="reports-dot" aria-hidden="true" />
				{props.part.text}
			</span>
		</Match>
		<Match when={props.cut && props.part.cut}>
			<span class="su-cut" title={props.part.text}>
				{props.part.text}
			</span>
		</Match>
	</Switch>
);

const PILLS: Record<
	Extract<State, { kind: "pill" }>["status"],
	{ glyph: () => JSX.Element; label: string }
> = {
	waiting: { glyph: Ring, label: "Waiting" },
	queued: { glyph: Ring, label: "Queued" },
	running: { glyph: Pulse, label: "Running" },
	failed: { glyph: () => <Icon name="warning" />, label: "Failed" },
	canceled: { glyph: () => <Icon name="close" />, label: "Canceled" },
};

const StepState = (props: { state: State }) => {
	const as = <Kind extends State["kind"]>(kind: Kind) =>
		props.state.kind === kind
			? (props.state as Extract<State, { kind: Kind }>)
			: undefined;
	return (
		<Switch>
			<Match when={as("text")}>{(state) => <>{state().text}</>}</Match>
			<Match when={as("token")}>
				{(state) => (
					<>
						<Tag tone={state().tone} title={state().holder}>
							{state().text}
							<Show when={state().holder}>
								{(holder) => <Broken name={holder()} />}
							</Show>
						</Tag>
						{state().after}
					</>
				)}
			</Match>
			<Match when={as("pill")}>
				{(state) => (
					<span class="rn-st" data-status={state().status}>
						{PILLS[state().status].glyph()}
						{PILLS[state().status].label}
						<Show when={state().time}>
							{(time) => (
								<>
									{" "}
									<b>{time()}</b>
								</>
							)}
						</Show>
					</span>
				)}
			</Match>
		</Switch>
	);
};

/** The design system's Token, whose words wrap. Its component cuts them, and would leave the chunk of a page that has it. */
export const Tag = (props: {
	tone: "yellow" | "red" | "gray";
	title?: string | undefined;
	children: JSX.Element;
}) => (
	<span class="ui-token" data-tone={props.tone} title={props.title}>
		<span>{props.children}</span>
	</span>
);

/** A repository's name, which breaks after its slash first. */
const Broken = (props: { name: string }) => {
	const at = () => props.name.indexOf("/") + 1;
	return (
		<>
			{props.name.slice(0, at())}
			<wbr />
			{props.name.slice(at())}
		</>
	);
};

const StepAction = (props: {
	action: Action;
	primary: boolean;
	busy: boolean;
	onPress?: ((press: Press, button: HTMLButtonElement) => void) | undefined;
}) => {
	const variant = () => (props.primary ? "primary" : "secondary");
	return (
		<Switch>
			<Match when={"href" in props.action && props.action}>
				{(action) => (
					<ButtonLink
						variant={variant()}
						href={action().href}
						rel={action().external ? REL : undefined}
						aria-label={action().label}
					>
						<Words action={props.action} />
					</ButtonLink>
				)}
			</Match>
			<Match when={"press" in props.action && props.action}>
				{(action) => (
					<Button
						variant={variant()}
						disabled={props.busy}
						aria-haspopup={action().press === "revoke" ? "dialog" : undefined}
						aria-label={action().label}
						onClick={(event) =>
							props.onPress?.(action().press, event.currentTarget)
						}
					>
						<Words action={props.action} />
					</Button>
				)}
			</Match>
		</Switch>
	);
};

/** The label, whose last words a narrow row leaves out. */
const Words = (props: { action: Action }) => (
	<Show when={props.action.short} fallback={props.action.label}>
		{(short) => (
			<span>
				{short()}{" "}
				<span class="su-more" data-fits={props.action.fits ? "" : undefined}>
					{props.action.label.slice(short().length).trim()}
				</span>
			</span>
		)}
	</Show>
);
