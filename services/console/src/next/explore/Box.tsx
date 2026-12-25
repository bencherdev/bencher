import Icon from "@bencherdev/ui/Icon";
import Menu from "@bencherdev/ui/Menu";
import TextInput from "@bencherdev/ui/TextInput";
import Tooltip from "@bencherdev/ui/Tooltip";
import Truncate from "@bencherdev/ui/Truncate";
import {
	For,
	Index,
	type JSX,
	Show,
	createEffect,
	createMemo,
	createSignal,
	on,
	onCleanup,
	onMount,
} from "solid-js";
import { restsOf } from "../plot/distinct";
import type { Listed } from "../reports/Controls";
import { MAX_ENTRIES } from "../query/query";
import { OPTIONS } from "./queries";

export interface BoxValue {
	label: string;
	/** Quiet text under the label, such as a measure's units. */
	detail?: string | undefined;
	/** The value's name in its remove control, when not the box's, which then says its whole label. */
	noun?: string | undefined;
	/** The label is an expression, which reads as code and is cut at its end. */
	expression?: boolean | undefined;
}

export interface Option {
	value: string;
	label: string;
	detail?: string | undefined;
}

export type Choices = Listed<Option>;

/** The first choices of a list held whole, with a count of the rest. */
export const choicesOf = (options: Option[]): Choices => ({
	options: options.slice(0, OPTIONS),
	more: Math.max(0, options.length - OPTIONS),
});

const SEARCH_DELAY = 150;

export const Cross = () => (
	<svg
		viewBox="0 0 24 24"
		width="12"
		height="12"
		fill="none"
		stroke="currentColor"
		stroke-width="2.4"
		stroke-linecap="round"
		aria-hidden="true"
	>
		<path d="M6 6l12 12M18 6L6 18" />
	</svg>
);

/** One box of the query: its values, each with a remove control, and an add control that searches. */
const Box = (props: {
	title: string;
	/** The value's name in a control's label, such as `branch`. */
	noun: string;
	values: BoxValue[];
	hint?: string | undefined;
	/** Each value keeps a second line for its detail, held before the detail arrives. */
	twoLine?: boolean | undefined;
	readOnly?: boolean | undefined;
	/** The box holds as many values as the query reads: its add control says so instead. */
	full?: boolean | undefined;
	/** How many values the query reads, when not the eight of the other boxes. */
	cap?: number | undefined;
	/** Why nothing can be added, which its add control shows locked. */
	locked?: string | undefined;
	/** What lifts the lock, under the locked add control. */
	unlock?: JSX.Element;
	onRemove: (index: number) => void;
	/** The add control's choices, read once it opens; `text` is what the reader searched. */
	options: (text: () => string) => () => Choices;
	onAdd: (option: Option) => void;
	/** The add control opened. */
	onOpen?: (() => void) | undefined;
	/** What the menu says when it has nothing to offer. */
	empty?: string | undefined;
	/** Rows of the children's own, each with a remove control. */
	rows?: number | undefined;
	children?: JSX.Element;
}) => {
	const [open, setOpen] = createSignal(false);
	const held = () => props.values.length + (props.rows ?? 0);
	// A remove control names its value by what tells it apart from the others.
	const names = createMemo(() => {
		const rests = restsOf(
			props.values.flatMap(({ noun, label }) => (noun ? [] : label)),
		);
		return props.values.map(({ noun, label }) =>
			noun ? `${noun} ${label}` : `${props.noun} ${rests.shift() ?? label}`,
		);
	});
	let box: HTMLFieldSetElement | undefined;
	let add: HTMLButtonElement | undefined;
	// A removed row takes its focused control with it: the next row's, or Add, takes focus back.
	let refocus: number | undefined;
	const removes = () => [
		...(box?.querySelectorAll<HTMLButtonElement>(".ex-x") ?? []),
	];
	onMount(() =>
		box?.addEventListener(
			"click",
			(event) => {
				const remove =
					event.target instanceof Element
						? event.target.closest<HTMLButtonElement>(".ex-x")
						: null;
				refocus =
					remove && remove === document.activeElement
						? removes().indexOf(remove)
						: undefined;
			},
			true,
		),
	);
	createEffect(
		on(
			() => props.values.length + (props.rows ?? 0),
			() => {
				const at = refocus;
				refocus = undefined;
				if (at !== undefined) {
					(removes()[at] ?? add)?.focus();
				}
			},
			{ defer: true },
		),
	);
	return (
		<fieldset ref={box} class="ex-box" aria-label={props.title}>
			<div class="ex-eh">
				<span>{props.title}</span>
				<Show when={props.hint}>
					<span class="ex-hint">{props.hint}</span>
				</Show>
			</div>
			<Index each={props.values}>
				{(value, index) => (
					<div class="ex-val" classList={{ "ex-val2": props.twoLine }}>
						<Truncate
							class={value().expression ? "pl-mono" : ""}
							text={value().label}
							tail={!value().expression}
							reveal
						/>
						<Show when={props.twoLine}>
							<span class="ex-k">{value().detail}</span>
						</Show>
						<Show when={!props.readOnly}>
							<button
								type="button"
								class="ex-x"
								aria-label={`Remove ${names()[index] ?? value().label}`}
								onClick={() => props.onRemove(index)}
							>
								<Cross />
							</button>
						</Show>
					</div>
				)}
			</Index>
			{props.children}
			<Show when={props.locked && !props.readOnly ? props.locked : undefined}>
				{(why) => (
					<span class="ex-anchor">
						<Tooltip tip={why()}>
							<button
								type="button"
								class="ex-add ex-locked"
								aria-disabled="true"
							>
								<Icon name="read-only" />
								Add {props.noun}
							</button>
						</Tooltip>
					</span>
				)}
			</Show>
			<Show when={props.locked && !props.readOnly}>{props.unlock}</Show>
			<Show when={props.full && !(props.readOnly || props.locked)}>
				<span class="ex-anchor">
					<button
						type="button"
						class="ex-add ex-locked"
						aria-disabled="true"
						aria-label={`Add ${props.noun}, ${held()} of ${props.cap ?? MAX_ENTRIES}`}
					>
						{held()} of {props.cap ?? MAX_ENTRIES}
					</button>
				</span>
			</Show>
			<Show when={!(props.readOnly || props.full || props.locked)}>
				<span class="ex-anchor">
					<button
						ref={add}
						type="button"
						class="ex-add"
						classList={{ "ex-hot": open() }}
						aria-haspopup="menu"
						aria-expanded={open()}
						onClick={() => {
							if (!open()) {
								props.onOpen?.();
							}
							setOpen(!open());
						}}
					>
						<svg
							viewBox="0 0 24 24"
							width="12"
							height="12"
							fill="none"
							stroke="currentColor"
							stroke-width="2.4"
							stroke-linecap="round"
							aria-hidden="true"
						>
							<path d="M12 5v14M5 12h14" />
						</svg>
						Add {props.noun}
					</button>
					<Show when={open()}>
						<SearchMenu
							label={`Add ${props.noun}`}
							search={`Search ${props.title.toLowerCase()}`}
							anchor={add}
							options={props.options}
							empty={props.empty}
							onClose={() => setOpen(false)}
							onPick={(option) => {
								setOpen(false);
								props.onAdd(option);
							}}
						/>
					</Show>
				</span>
			</Show>
		</fieldset>
	);
};

export default Box;

/** Choices under a search box that narrows them; the search takes the focus as it opens. */
export const SearchMenu = (props: {
	label: string;
	/** What the search box shows before anything is typed, and its name unless `searchName` says more. */
	search: string;
	searchName?: string | undefined;
	anchor: HTMLElement | undefined;
	options: (text: () => string) => () => Choices;
	empty?: string | undefined;
	onClose: () => void;
	onPick: (option: Option) => void;
}) => {
	const [typed, setTyped] = createSignal("");
	const [text, setText] = createSignal("");
	let timer: ReturnType<typeof setTimeout> | undefined;
	onCleanup(() => clearTimeout(timer));
	const options = props.options(text);
	return (
		<Menu
			label={props.label}
			anchor={props.anchor}
			onClose={props.onClose}
			more={options().more}
			header={
				<TextInput
					type="search"
					size="sm"
					aria-label={props.searchName ?? props.search}
					placeholder={props.search}
					value={typed()}
					onInput={(event) => {
						const value = event.currentTarget.value;
						setTyped(value);
						clearTimeout(timer);
						timer = setTimeout(() => setText(value.trim()), SEARCH_DELAY);
					}}
				/>
			}
		>
			<For
				each={options().options}
				fallback={
					<p class="ex-none">{text() ? "No matches" : (props.empty ?? "")}</p>
				}
			>
				{(option) => (
					<button
						type="button"
						role="menuitem"
						tabindex={-1}
						class="ui-menu-item"
						onClick={() => props.onPick(option)}
					>
						<span class="ui-parts ex-opt">
							<Truncate text={option.label} tail />
							<Show when={option.detail}>
								{(detail) => <Truncate class="ex-n" text={detail()} />}
							</Show>
						</span>
					</button>
				)}
			</For>
		</Menu>
	);
};
