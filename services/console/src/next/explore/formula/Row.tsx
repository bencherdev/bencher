import Button from "@bencherdev/ui/Button";
import Icon from "@bencherdev/ui/Icon";
import TextInput from "@bencherdev/ui/TextInput";
import Truncate from "@bencherdev/ui/Truncate";
import {
	For,
	type JSX,
	Show,
	createEffect,
	createMemo,
	createUniqueId,
	on,
} from "solid-js";
import { formatCount } from "../../plot/count";
import Tag from "../../tag";
import { type Field, UNITLESS } from "./draft";
import css from "./formula.css?inline";
import {
	type Binding,
	type Source,
	boundTo,
	firstSuggestion,
	isBound,
	nameFor,
	suggestionsAt,
	withSource,
	wordAt,
} from "./names";
import type { Session } from "./session";

/** The keys that move the caret to another word. */
const MOVES: ReadonlySet<string> = new Set([
	"ArrowLeft",
	"ArrowRight",
	"Home",
	"End",
]);

/** How many units the field lists at once, as an add menu does. */
const OPTIONS = 32;

const plural = (count: number, one: string) =>
	`${formatCount(count)} ${count === 1 ? one : `${one}s`}`;

/** A press that leaves the focus, and so the menu under the field that has it, until it is over. */
const holdsFocus = (event: MouseEvent) => {
	if (!(event.target instanceof HTMLInputElement)) {
		event.preventDefault();
	}
};

/** One thing a menu offers, by its label over what tells it apart. */
const Offer = (props: {
	label: string;
	detail?: string | undefined;
	tag?: boolean | undefined;
}) => (
	<span class="ui-parts ex-opt">
		<Show when={props.tag} fallback={<Truncate text={props.label} tail />}>
			<Tag class="ex-tag" tag={props.label} />
		</Show>
		<Show when={props.detail}>
			{(detail) => <Truncate class="ex-n" text={detail()} />}
		</Show>
	</span>
);

/** The row a formula is edited in: its expression, name, and units, over what each of its variables reads. In a sheet, the sheet's Done is the row's. */
const Row = (props: {
	session: Session;
	sheet: boolean;
	onDone: () => void;
	onUndo: () => void;
}) => {
	const { session } = props;
	const { draft, edit, judged, menu, setMenu } = session;
	const fields: Partial<Record<Field, HTMLInputElement>> = {};
	let vars: HTMLDivElement | undefined;
	const caret = () =>
		fields.expression?.selectionStart ?? draft().expression.length;

	// Each move of the focus is asked for once, and one of the units opens no menu over a fault.
	let moving = false;
	createEffect(
		on(session.focus, ({ field, selects }) => {
			const input = fields[field];
			moving = true;
			input?.focus();
			moving = false;
			if (selects === "all") {
				input?.select();
			} else if (selects) {
				input?.setSelectionRange(selects.caret, selects.caret);
				offer();
			}
		}),
	);

	const suggested = createMemo(() => {
		const open = menu();
		return open?.at === "expression"
			? suggestionsAt(draft(), open.caret, session.offered())
			: [];
	});
	/** The menu for the word at the caret, or once there is nothing to offer for it, that of a name bound to nothing. */
	const offer = () => {
		const at = { at: "expression", caret: caret() } as const;
		if (suggestionsAt(draft(), at.caret, session.offered()).length > 0) {
			setMenu(at);
			return;
		}
		const loose = judged().names.find(
			(name) => !isBound(boundTo(draft().variables, name), session.sources()),
		);
		const open = menu();
		if (loose === undefined) {
			setMenu(undefined);
		} else if (!(open?.at === "variable" && open.name === loose)) {
			setMenu({ at: "variable", name: loose, passive: true });
		}
	};
	const take = (source: Source) => {
		const { caret, ...changes } = withSource(
			draft(),
			(menu() as { caret: number }).caret,
			source,
			session.parser,
		);
		setMenu(undefined);
		edit(changes);
		session.setFocus({ field: "expression", selects: { caret } });
	};

	const units = createMemo(() => {
		const open = menu();
		if (open?.at !== "units") {
			return [];
		}
		const text = (open.text ?? "").trim().toLowerCase();
		return [
			...new Set([
				UNITLESS,
				...session.sources().measures.map(({ units }) => units),
				...session.parser.units,
			]),
		].filter((units) => units.toLowerCase().includes(text));
	});
	const takeUnits = (units: string) => {
		setMenu(undefined);
		edit({ units });
	};
	const openUnits = (input: HTMLInputElement) => {
		if (!moving && !input.readOnly && menu()?.at !== "units") {
			setMenu({ at: "units" });
		}
	};

	// A word still being typed is no fault while its menu offers what it may become.
	const typing = () => {
		const open = menu();
		return open?.at === "expression" && suggested().length > 0
			? wordAt(draft().expression, open.caret)?.word
			: undefined;
	};
	const fault = () => {
		const found = judged().fault;
		const word = typing();
		return found &&
			word !== undefined &&
			[`${word} is not bound`, `unexpected ${word}`].includes(found.text)
			? undefined
			: found;
	};
	const invalid = (field: Field) => fault()?.field === field || undefined;
	const pills = createMemo(
		() =>
			judged().names.filter(
				(name) => name !== typing() || boundTo(draft().variables, name),
			),
		[],
		{ equals: (a, b) => a.join() === b.join() },
	);

	const input = (field: Field) => ({
		size: "sm" as const,
		slug: true,
		ref: (element: HTMLInputElement) => {
			fields[field] = element;
		},
		"aria-invalid": invalid(field),
	});
	return (
		// biome-ignore lint/a11y/useSemanticElements: a fieldset is no grid of its own in every browser
		<div
			class="ex-f"
			role="group"
			aria-label="Formula"
			onKeyDown={(event) => {
				if (event.key !== "Escape" || event.defaultPrevented) {
					return;
				}
				event.preventDefault();
				if (menu()) {
					setMenu(undefined);
				} else {
					props.onUndo();
				}
			}}
		>
			<style>{css}</style>
			<Labeled area="x" label="Formula">
				<Combobox
					label="Measures and parameters"
					choices={suggested()}
					active={activeOf(menu(), () =>
						firstSuggestion(
							suggested(),
							wordAt(draft().expression, caret())?.typed ?? "",
						),
					)}
					completes
					onActive={(active) => setMenu(withActive(menu(), active))}
					onPick={take}
					onClose={() => setMenu(undefined)}
					item={(source) => (
						<Offer
							label={source.label}
							detail={source.detail}
							tag={source.kind === "parameter"}
						/>
					)}
				>
					{(combobox) => (
						<TextInput
							{...input("expression")}
							class="pl-mono"
							aria-label="Formula"
							{...combobox}
							value={draft().expression}
							onInput={(event) => {
								edit({ expression: event.currentTarget.value });
								offer();
							}}
							// The menu is for the word the caret was in.
							onClick={() => {
								if (menu()?.at === "expression") {
									offer();
								}
							}}
							onKeyDown={(event) => {
								combobox.onKeyDown(event);
								const open = menu();
								if (open?.at === "expression" && MOVES.has(event.key)) {
									setMenu(undefined);
								}
								if (
									!event.defaultPrevented &&
									event.key === "ArrowDown" &&
									open?.at === "variable"
								) {
									event.preventDefault();
									vars
										?.querySelector<HTMLElement>('[role="menuitem"]')
										?.focus();
								}
							}}
						/>
					)}
				</Combobox>
			</Labeled>
			<Labeled area="n" label="Name">
				<TextInput
					{...input("name")}
					aria-label="Name"
					placeholder={judged().measure?.name ?? judged().formula.expression}
					value={draft().name}
					onInput={(event) => edit({ name: event.currentTarget.value })}
				/>
			</Labeled>
			<Labeled area="u" label="Units">
				<Combobox
					label="Units"
					choices={units().slice(0, OPTIONS)}
					more={units().length - OPTIONS}
					active={activeOf(menu(), () => units().indexOf(draft().units))}
					onActive={(active) => setMenu(withActive(menu(), active))}
					onPick={takeUnits}
					onClose={() => setMenu(undefined)}
					item={(units) => <Offer label={units} />}
				>
					{(combobox) => (
						<TextInput
							{...input("units")}
							aria-label="Units"
							{...combobox}
							// Only a measure on its own has units that are not the reader's.
							readOnly={judged().measure !== undefined}
							value={judged().measure?.units ?? draft().units}
							onFocus={(event) => {
								if (!moving) {
									event.currentTarget.select();
								}
								openUnits(event.currentTarget);
							}}
							onClick={(event) => openUnits(event.currentTarget)}
							onInput={(event) => {
								const units = event.currentTarget.value;
								edit({ units });
								setMenu({ at: "units", text: units });
							}}
						/>
					)}
				</Combobox>
			</Labeled>
			<Show when={!props.sheet}>
				<Button size="sm" class="ex-fdone" onClick={() => props.onDone()}>
					Done
				</Button>
			</Show>
			<div ref={vars} class="ex-fvars" onMouseDown={holdsFocus}>
				<For each={pills()}>
					{(name) => <Variable name={name} session={session} />}
				</For>
				<Show when={fault()}>
					{(fault) => (
						<div class="ex-fwrong">
							<p class="ferror" role="status">
								{fault().text}
							</p>
							<Show when={judged().edited}>
								<button
									type="button"
									class="lnk"
									onClick={() => props.onUndo()}
								>
									Undo
								</button>
							</Show>
						</div>
					)}
				</Show>
				<Show when={session.lines() !== undefined}>
					<span
						class="ex-fcount"
						classList={{ "ex-zero": session.lines() === 0 }}
						role="status"
					>
						{plural(session.lines() ?? 0, "line")}
					</span>
				</Show>
			</div>
		</div>
	);
};

export default Row;

const Labeled = (props: {
	area: string;
	label: string;
	children: JSX.Element;
}) => (
	<div class={`ex-ff ex-f${props.area}`}>
		<span class="eyebrow" aria-hidden="true">
			{props.label}
		</span>
		{props.children}
	</div>
);

type Menu = ReturnType<Session["menu"]>;

const activeOf = (menu: Menu, fallback: () => number): number =>
	menu && "active" in menu && menu.active !== undefined
		? menu.active
		: fallback();

const withActive = (menu: Menu, active: number): Menu =>
	menu?.at === "expression" || menu?.at === "units"
		? { ...menu, active }
		: menu;

/** What makes an input the field of a combobox. */
interface ComboboxInput {
	role: "combobox";
	"aria-autocomplete": "list";
	"aria-expanded": boolean;
	"aria-controls": string | undefined;
	"aria-activedescendant": string | undefined;
	onKeyDown: (event: KeyboardEvent) => void;
	onBlur: () => void;
}

/** A field with its choices under it. The field keeps the focus: the arrows move the highlight, and Enter takes it. */
const Combobox = <T,>(props: {
	label: string;
	/** None closes the list. */
	choices: readonly T[];
	/** How many choices there are past these. */
	more?: number;
	/** The place of the highlighted one, or -1. */
	active: number;
	/** Tab takes the highlighted one too, as it completes a word. */
	completes?: boolean;
	onActive: (index: number) => void;
	onPick: (choice: T) => void;
	onClose: () => void;
	item: (choice: T) => JSX.Element;
	children: (input: ComboboxInput) => JSX.Element;
}) => {
	const id = createUniqueId();
	const optionId = (index: number) => `${id}-${index}`;
	const open = () => props.choices.length > 0;
	let list: HTMLDivElement | undefined;
	createEffect(() => {
		if (open()) {
			list?.children[props.active]?.scrollIntoView({ block: "nearest" });
		}
	});
	const move = (by: 1 | -1) => {
		const count = props.choices.length;
		const from = props.active < 0 && by < 0 ? count : props.active;
		props.onActive((from + by + count) % count);
	};
	const onKeyDown = (event: KeyboardEvent) => {
		if (!open()) {
			return;
		}
		const takes =
			event.key === "Enter" ||
			(props.completes && event.key === "Tab" && !event.shiftKey);
		if (event.key === "ArrowDown" || event.key === "ArrowUp") {
			event.preventDefault();
			move(event.key === "ArrowDown" ? 1 : -1);
		} else if (takes) {
			event.preventDefault();
			const choice = props.choices[props.active];
			if (choice === undefined) {
				props.onClose();
			} else {
				props.onPick(choice);
			}
		} else if (event.key === "Tab") {
			// The focus would stop at a list that scrolls.
			props.onClose();
		}
	};
	return (
		<span class="ex-anchor">
			{props.children({
				role: "combobox",
				"aria-autocomplete": "list",
				get "aria-expanded"() {
					return open();
				},
				get "aria-controls"() {
					return open() ? id : undefined;
				},
				get "aria-activedescendant"() {
					return open() && props.active >= 0
						? optionId(props.active)
						: undefined;
				},
				onKeyDown,
				onBlur: () => {
					if (open()) {
						props.onClose();
					}
				},
			})}
			<Show when={open()}>
				<div class="ui-menu ex-fsug">
					<div
						ref={list}
						id={id}
						role="listbox"
						aria-label={props.label}
						class="ui-menu-list"
						onMouseDown={(event) => event.preventDefault()}
					>
						<For each={props.choices}>
							{(choice, index) => (
								<button
									type="button"
									role="option"
									id={optionId(index())}
									aria-selected={index() === props.active}
									tabindex={-1}
									class="ui-menu-item"
									onClick={() => props.onPick(choice)}
								>
									{props.item(choice)}
								</button>
							)}
						</For>
						<Show when={(props.more ?? 0) > 0}>
							<button
								type="button"
								role="option"
								aria-selected={false}
								class="ui-menu-item"
								disabled
							>
								{formatCount(props.more ?? 0)} more
							</button>
						</Show>
					</div>
				</div>
			</Show>
		</span>
	);
};

const FOLLOWS = "";

/** A variable: its name, then what it reads, and for a measure which of its metrics. */
const Variable = (props: { name: string; session: Session }) => {
	const { draft, edit, menu, setMenu, sources, offered, metricsBox } =
		props.session;
	const { SearchMenu, choicesOf, exactFirst } = props.session.shared;
	let source: HTMLButtonElement | undefined;
	let metric: HTMLButtonElement | undefined;
	const binding = (): Binding | undefined => {
		const found = boundTo(draft().variables, props.name);
		return isBound(found, sources()) ? found : undefined;
	};
	const measure = () => {
		const read = binding();
		return read && "measure" in read
			? {
					...read,
					...sources().measures.find(({ uuid }) => uuid === read.measure),
				}
			: undefined;
	};
	const parameter = () => {
		const read = binding();
		return read && "parameter" in read ? read.parameter : undefined;
	};
	/** How many of the variants have a number to read, when not all do. */
	const partial = () => {
		const key = parameter();
		const all = sources().variants;
		const numbers =
			key === undefined
				? all.length
				: all.filter((variant) => typeof variant[key] === "number").length;
		return numbers < all.length
			? `${formatCount(numbers)} of ${plural(all.length, "variant")}`
			: undefined;
	};
	/** What the first control shows, which its name starts with. */
	const shown = () => {
		const read = measure();
		return read
			? `${read.name} ${read.units}`
			: [`${parameter()}=`, partial()].filter(Boolean).join(" ");
	};
	const box = () => metricsBox().join(", ") || "every metric";
	const opened = (at: "variable" | "metric") => {
		const open = menu();
		return open?.at === at && open.name === props.name ? open : undefined;
	};
	const toggle = (at: "variable" | "metric") =>
		setMenu(opened(at) ? undefined : { at, name: props.name });
	const bind = (next: Binding) => {
		setMenu(undefined);
		edit({ variables: { ...draft().variables, [props.name]: next } });
	};
	// Nothing is found by an unbound name, so the short list goes first and both show, then the metric names.
	const choices = createMemo(() => {
		const all = offered();
		const parameters = all.filter(({ kind }) => kind === "parameter");
		return binding()
			? all.filter(({ kind }) => kind !== "metric")
			: [...parameters, ...all.filter(({ kind }) => kind !== "parameter")];
	});
	const pick = (index: string) => {
		const source = choices()[Number(index)];
		if (source) {
			bind(source.binding);
		}
	};
	const search = () =>
		offered().some(({ kind }) => kind === "parameter")
			? { search: "Search", searchName: "Search measures and parameters" }
			: { search: "Search measures" };
	return (
		<span
			class="ex-fv ex-anchor"
			classList={{ "ex-floose": binding() === undefined }}
		>
			<span class="ex-fvar">
				<Truncate text={props.name} />
			</span>
			<button
				ref={source}
				type="button"
				class="ex-fsrc"
				classList={{ "ex-hot": opened("variable") !== undefined }}
				aria-haspopup="menu"
				aria-expanded={opened("variable") !== undefined}
				aria-label={
					binding() ? `${shown()}, read by ${props.name}` : `Bind ${props.name}`
				}
				onClick={() => toggle("variable")}
			>
				<Show when={binding()} fallback="Bind">
					<Show
						when={measure()}
						fallback={
							<>
								<Tag class="ex-tag" tag={`${parameter()}=`} />{" "}
								<Show when={partial()}>
									{(count) => <span class="ex-fmiss">{count()}</span>}
								</Show>
							</>
						}
					>
						{(measure) => (
							<>
								<Truncate text={measure().name ?? ""} tail />{" "}
								<Truncate class="ex-funits" text={measure().units ?? ""} />
							</>
						)}
					</Show>
				</Show>
			</button>
			<Show when={measure()}>
				{(read) => (
					<button
						ref={metric}
						type="button"
						class="ex-fsrc"
						classList={{ "ex-hot": opened("metric") !== undefined }}
						aria-haspopup="menu"
						aria-expanded={opened("metric") !== undefined}
						aria-label={`${read().metric ?? box()}, metric of ${props.name}`}
						onClick={() => toggle("metric")}
					>
						<Truncate
							class={read().metric === undefined ? "ex-fbox" : ""}
							text={read().metric ?? box()}
						/>
					</button>
				)}
			</Show>
			<Show when={opened("variable")}>
				{(open) => (
					<SearchMenu
						label={`Bind ${props.name}`}
						{...search()}
						// A metric's name starts on it, or it would be under every parameter and measure.
						given={
							choices().some(
								({ kind, name }) =>
									kind === "metric" && nameFor(name) === props.name,
							)
								? props.name
								: undefined
						}
						passive={open().passive}
						anchor={source}
						options={(text) => () =>
							choicesOf(
								exactFirst(
									choices()
										.map(({ label, detail, find }, index) => ({
											value: String(index),
											label,
											detail,
											find,
										}))
										.filter(({ find }) =>
											find.toLowerCase().includes(text().toLowerCase()),
										),
									text(),
									({ label }) => label,
								),
							)
						}
						row={(option) => (
							<button
								type="button"
								role="menuitem"
								tabindex={-1}
								class="ui-menu-item"
								onClick={() => pick(option.value)}
							>
								<Offer
									label={option.label}
									detail={option.detail}
									tag={choices()[Number(option.value)]?.kind === "parameter"}
								/>
							</button>
						)}
						onClose={() => setMenu(undefined)}
						onPick={({ value }) => pick(value)}
					/>
				)}
			</Show>
			<Show when={opened("metric") && measure()}>
				{(read) => {
					const names = () => [
						...new Set([
							...(sources().metrics.get(read().measure) ?? []),
							...[read().metric].filter((name) => name !== undefined),
						]),
					];
					const pickMetric = (name: string) =>
						bind({
							measure: read().measure,
							...(name !== FOLLOWS && { metric: name }),
						});
					return (
						<SearchMenu
							label={`Metric of ${props.name}`}
							search="Search metrics"
							anchor={metric}
							options={(text) => () =>
								choicesOf(
									[
										{ value: FOLLOWS, label: "Metrics box", detail: box() },
										...names().map((name) => ({ value: name, label: name })),
									].filter(({ label }) =>
										label.toLowerCase().includes(text().toLowerCase()),
									),
								)
							}
							row={(option) => (
								<button
									type="button"
									role="menuitemradio"
									aria-checked={option.value === (read().metric ?? FOLLOWS)}
									tabindex={-1}
									class="ui-menu-item"
									onClick={() => pickMetric(option.value)}
								>
									<Icon name="check" class="ui-menu-check" />
									<Offer label={option.label} detail={option.detail} />
								</button>
							)}
							onClose={() => setMenu(undefined)}
							onPick={({ value }) => pickMetric(value)}
						/>
					);
				}}
			</Show>
		</span>
	);
};
