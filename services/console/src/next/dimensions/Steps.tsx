import Icon from "@bencherdev/ui/Icon";
import TextInput from "@bencherdev/ui/TextInput";
import Truncate from "@bencherdev/ui/Truncate";
import {
	For,
	Show,
	batch,
	createEffect,
	createMemo,
	createSignal,
	on,
} from "solid-js";
import type { JsonMeasure, Scale } from "../../types/bencher";
import { defaultScale, symbolOf } from "../plot/units";
import type { Saves } from "./saves";
import {
	MAX_STEPS,
	type StepRow,
	factorOf,
	factorText,
	faultsOf,
	isBlank,
	sameScale,
	scaleOf,
	sorted,
	withoutCommas,
} from "./scale";

/** The measure's own symbol after a factor, so `1,000 ns` never reads as 1,000 of the step's units. */
const Own = (props: { units: string }) => (
	<span class="dm-own">
		<Truncate text={symbolOf(props.units)} />
	</span>
);

const TextStep = (props: { factor: number; units: string; own: string }) => (
	<div class="dm-step" classList={{ "dm-step-own": props.factor === 1 }}>
		<span class="dm-factor">{factorText(props.factor)}</span>
		<Show
			// Units with no symbol would read twice on their own row.
			when={props.factor !== 1 || symbolOf(props.own) !== props.own}
			fallback={<span />}
		>
			<Own units={props.own} />
		</Show>
		<span class="dm-units">
			<Truncate text={props.units} reveal />
		</span>
	</div>
);

/** A measure's scale, its own units in their place at 1. */
const ReadSteps = (props: { measure: JsonMeasure }) => {
	const scale = () => props.measure.scale ?? defaultScale(props.measure.units);
	return (
		<Show when={scale().length > 0} fallback="None">
			<div class="dm-steps">
				<For
					each={[{ factor: 1, units: props.measure.units }, ...scale()].sort(
						(a, b) => a.factor - b.factor,
					)}
				>
					{({ factor, units }) => (
						<TextStep factor={factor} units={units} own={props.measure.units} />
					)}
				</For>
			</div>
		</Show>
	);
};

/** The place of the measure's own units among the ids of its rows. */
const OWN = 0;

interface Shown {
	rows: StepRow[];
	/** The scale the rows were last saved as. */
	scale: Scale;
	/** The scale that Use default took the place of, until the next change. */
	undo: Scale | undefined;
}

/** A measure's scale as a table its editor types in. A row is saved when the focus leaves it, or on Enter. */
const EditSteps = (props: { measure: JsonMeasure; saves: Saves }) => {
	const own = createMemo(() => props.measure.units);
	const fallback = createMemo(() => defaultScale(own()));
	const stored = () => props.measure.scale ?? fallback();
	let ids = OWN;
	let edits = 0;
	const savedRow = (id: number, factor: number, units: string): StepRow => {
		const saved = { factor: factorText(factor), units };
		return { id, ...saved, saved, edit: 0, left: false };
	};
	/** The rows of a scale. A factor that has a row keeps it. */
	const rowsOf = (scale: Scale, rows: readonly StepRow[]) =>
		scale.map(({ factor, units }) =>
			savedRow(
				rows.find(({ saved }) => saved?.factor === factorText(factor))?.id ??
					++ids,
				factor,
				units,
			),
		);
	const first: Shown = {
		rows: rowsOf(stored(), []),
		scale: stored(),
		undo: undefined,
	};
	const [shown, setShown] = createSignal(first);
	const rows = () => shown().rows;
	const setRows = (rows: StepRow[]) => setShown((was) => ({ ...was, rows }));
	const faults = createMemo(() => faultsOf(own(), rows()));

	let body: HTMLDivElement | undefined;
	let add: HTMLButtonElement | undefined;
	// Moving a row blurs the field in it, which is no one leaving it.
	let holding = false;
	/**
	 * Makes a change that may move or drop the row the focus is in. The focus
	 * stays, its caret at its digit, or goes to `next`, else to Add step.
	 */
	const hold = (
		change: () => void,
		next?: () => HTMLElement | undefined,
	): void => {
		const active = document.activeElement;
		const within = body?.contains(active);
		const field = active instanceof HTMLInputElement ? active : undefined;
		const { value = "", selectionStart, selectionEnd } = field ?? {};
		holding = true;
		batch(change);
		if (next) {
			(next() ?? add)?.focus();
		} else if (within && document.activeElement !== active) {
			(active?.isConnected ? (active as HTMLElement) : add)?.focus();
		}
		holding = false;
		if (within && field && document.activeElement === field) {
			const kept = field.value === value;
			if (kept || field.value === value.replaceAll(",", "")) {
				const at = (caret: number | null | undefined) => {
					const before = value.slice(0, caret ?? undefined);
					return (kept ? before : before.replaceAll(",", "")).length;
				};
				field.setSelectionRange(at(selectionStart), at(selectionEnd));
			}
		}
	};

	/** The row the focus is in. */
	let focused: number | undefined;
	const { press, save, confirm } = props.saves;
	const putBack = (confirmed: Shown) =>
		hold(() => {
			// A row that is being typed in stays as typed.
			const typed = rows().find(({ id, edit }) => id === focused && edit > 0);
			const back = confirmed.rows.map((row) =>
				row.id === typed?.id ? { ...typed, saved: row.saved } : row,
			);
			setShown({
				...confirmed,
				rows:
					typed && !back.some(({ id }) => id === typed.id)
						? [...back, { ...typed, saved: undefined }]
						: back,
			});
		});
	confirm(() => putBack(first));
	const change = (scale: Scale | null, next: Shown) => {
		setShown(next);
		save({ scale }, () => putBack(next));
	};
	/** Saves the rows, once none has a fault. */
	const saveRows = () => {
		if (faults().size > 0) {
			return;
		}
		const scale = scaleOf(rows());
		const saved = sorted(rows()).map(({ id }, index) => {
			const { factor, units } = scale[index] as Scale[number];
			return savedRow(id, factor, units);
		});
		if (sameScale(scale, shown().scale)) {
			setRows(saved);
		} else {
			change(scale, { rows: saved, scale, undo: undefined });
		}
	};
	// Another change of the scale, or one of this page's own that landed after the page was left.
	createEffect(
		on(
			stored,
			async (scale) => {
				await press.ended();
				if (
					sameScale(scale, shown().scale) ||
					rows().some(({ saved, edit }) => !saved || edit > 0)
				) {
					return;
				}
				const now = { rows: rowsOf(scale, rows()), scale, undo: undefined };
				if (confirm(() => putBack(now))) {
					hold(() => setShown(now));
				}
			},
			{ defer: true },
		),
	);

	/** Ends the typing in a row: an empty new one goes, a fault shows, and a valid scale is saved. */
	const leave = (id: number) => {
		setRows(
			rows().flatMap((row) =>
				row.id !== id ? [row] : isBlank(row) ? [] : [{ ...row, left: true }],
			),
		);
		saveRows();
	};
	// The row the focus has left, until the press that left it has landed.
	let leaving: number | undefined;
	const settle = () => {
		const id = leaving;
		leaving = undefined;
		if (id !== undefined) {
			hold(() => leave(id));
		}
	};

	const revert = (id: number) => {
		setRows(
			rows().flatMap((row) =>
				row.id !== id
					? [row]
					: row.saved
						? [{ ...row, ...row.saved, edit: 0, left: false }]
						: [],
			),
		);
		// What the row's fault held back.
		saveRows();
	};
	const crosses = () => [
		...(body?.querySelectorAll<HTMLButtonElement>(".dm-x") ?? []),
	];
	const remove = (id: number) => {
		settle();
		const at = rows().findIndex((row) => row.id === id);
		hold(
			() => {
				setRows(rows().filter((row) => row.id !== id));
				saveRows();
			},
			() => crosses()[Math.min(at, crosses().length - 1)],
		);
	};
	const addStep = () => {
		settle();
		const id = ++ids;
		hold(
			() =>
				setRows([
					...rows(),
					{
						id,
						factor: "",
						units: "",
						saved: undefined,
						edit: ++edits,
						left: false,
					},
				]),
			() =>
				body?.querySelector<HTMLElement>(".dm-step:last-child .ui-input") ??
				undefined,
		);
	};
	const useDefault = () => {
		settle();
		const { rows, scale: undo } = shown();
		const scale = fallback();
		const next = { rows: rowsOf(scale, rows), scale, undo };
		hold(() => {
			// Rows with a fault were never saved, so the scale can be the default already.
			if (sameScale(scale, undo)) {
				setRows(next.rows);
			} else {
				change(null, next);
			}
		});
	};
	const undoDefault = (scale: Scale) => {
		// Saving the row that this press left would leave nothing to undo.
		leaving = undefined;
		hold(() =>
			change(scale, { rows: rowsOf(scale, rows()), scale, undo: undefined }),
		);
	};

	/** The row whose factor is shown with no commas, as the focus has come to it. */
	const [bare, setBare] = createSignal<number>();
	const Field = (field: {
		row: StepRow;
		name: "factor" | "units";
		label: string;
	}) => {
		const inFactor = field.name === "factor";
		const fault = () => {
			const found = field.row.left ? faults().get(field.row.id) : undefined;
			return found?.key === field.name;
		};
		const leaveAs = (end: (id: number) => void) =>
			hold(() => {
				const { id } = field.row;
				end(id);
				if (inFactor) {
					setBare(id);
				}
			});
		return (
			<TextInput
				slug
				size="sm"
				class={`dm-${field.name}`}
				inputmode={inFactor ? "decimal" : undefined}
				aria-label={field.label}
				aria-invalid={fault() ? true : undefined}
				aria-describedby={fault() ? `dm-fault-${field.row.id}` : undefined}
				value={
					inFactor && bare() === field.row.id
						? withoutCommas(field.row.factor)
						: field.row[field.name]
				}
				onInput={({ currentTarget: { value } }) => {
					const { id } = field.row;
					batch(() => {
						setBare(undefined);
						setRows(
							rows().map((row) =>
								row.id === id
									? { ...row, [field.name]: value, edit: ++edits }
									: row,
							),
						);
					});
				}}
				onFocus={async ({ currentTarget }) => {
					const { id } = field.row;
					if (!inFactor || holding) {
						return;
					}
					// A press puts the caret at a digit first.
					await press.ended();
					if (document.activeElement === currentTarget) {
						hold(() => setBare(id));
					}
				}}
				onBlur={() => {
					if (!holding) {
						setBare(undefined);
					}
				}}
				onKeyDown={(event) => {
					if (event.isComposing) {
						return;
					}
					if (event.key === "Enter") {
						// Its keypress would land on the control the focus goes to.
						event.preventDefault();
						leaveAs(leave);
					} else if (event.key === "Escape") {
						leaveAs(revert);
					}
				}}
			/>
		);
	};
	const EditStep = (step: { row: StepRow }) => {
		const fault = () => (step.row.left ? faults().get(step.row.id) : undefined);
		return (
			// biome-ignore lint/a11y/useSemanticElements: A fieldset is no row of its grid's columns.
			<div
				class="dm-step"
				role="group"
				aria-label={step.row.factor ? `Step ${step.row.factor}` : "New step"}
				onFocusIn={() => {
					focused = step.row.id;
				}}
				onFocusOut={({ currentTarget, target, relatedTarget }) => {
					// Another window took the focus, and the field still has the page's.
					const away = document.activeElement === target;
					if (
						holding ||
						away ||
						currentTarget.contains(relatedTarget as Node | null)
					) {
						return;
					}
					focused = undefined;
					leaving = step.row.id;
					press.ended().then(settle);
				}}
			>
				<Field row={step.row} name="factor" label="Factor" />
				<Own units={own()} />
				<Field row={step.row} name="units" label="Units" />
				<button
					type="button"
					class="ex-x dm-x"
					aria-label={`Remove ${step.row.factor || "step"}`}
					onClick={() => remove(step.row.id)}
				>
					<Icon name="close" />
				</button>
				<Show when={fault()}>
					{(found) => (
						<p
							class="ferror dm-fault"
							id={`dm-fault-${step.row.id}`}
							role="alert"
						>
							{found().text}
						</p>
					)}
				</Show>
			</div>
		);
	};

	/** The rows by their ids, the measure's own units after the steps saved under 1, so each holds its place while it is typed in. */
	const order = createMemo(() => {
		const at =
			rows().findLastIndex(
				({ saved }) => saved && (factorOf(saved.factor) ?? 1) < 1,
			) + 1;
		return rows()
			.map(({ id }) => id)
			.toSpliced(at, 0, OWN);
	});
	const full = () => rows().length >= MAX_STEPS;
	const differs = () => {
		const typed = rows().filter((row) => !isBlank(row));
		return (
			typed.some(({ id }) => faults().has(id)) ||
			!sameScale(scaleOf(typed), fallback())
		);
	};
	return (
		<div ref={body}>
			<div class="dm-steps dm-edit">
				<For each={order()}>
					{(id) =>
						id === OWN ? (
							<TextStep factor={1} units={own()} own={own()} />
						) : (
							<Show when={rows().find((row) => row.id === id)}>
								{(row) => <EditStep row={row()} />}
							</Show>
						)
					}
				</For>
			</div>
			<div class="dm-scale-foot">
				<button
					ref={add}
					type="button"
					class="ex-add"
					classList={{ "ex-locked": full() }}
					aria-disabled={full()}
					aria-label={full() ? `${MAX_STEPS} of ${MAX_STEPS} steps` : undefined}
					onClick={() => {
						if (!full()) {
							addStep();
						}
					}}
				>
					<Show when={!full()} fallback={`${MAX_STEPS} of ${MAX_STEPS}`}>
						<svg
							class="ui-icon"
							viewBox="0 0 24 24"
							fill="none"
							stroke="currentColor"
							stroke-width="2"
							stroke-linecap="round"
							aria-hidden="true"
						>
							<path d="M12 5v14M5 12h14" />
						</svg>
						Add step
					</Show>
				</button>
				{/* Units with no default have nothing to go back to. */}
				<Show when={shown().undo || (fallback().length > 0 && differs())}>
					<button
						type="button"
						class="lnk"
						onClick={() => {
							const { undo } = shown();
							if (undo) {
								undoDefault(undo);
							} else {
								useDefault();
							}
						}}
					>
						{shown().undo ? "Undo" : "Use default"}
					</button>
				</Show>
			</div>
		</div>
	);
};

/** A measure's scale, which a reader sees and an editor sets. */
const Steps = (props: {
	measure: JsonMeasure;
	edit: boolean;
	saves: Saves;
}) => (
	<Show when={props.edit} fallback={<ReadSteps measure={props.measure} />}>
		<EditSteps measure={props.measure} saves={props.saves} />
	</Show>
);

export default Steps;
