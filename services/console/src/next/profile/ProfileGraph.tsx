import Button from "@bencherdev/ui/Button";
import Segmented from "@bencherdev/ui/Segmented";
import Skeleton from "@bencherdev/ui/Skeleton";
import TextInput from "@bencherdev/ui/TextInput";
import { THEME_ATTRIBUTE } from "@bencherdev/ui/ThemeToggle";
import Truncate from "@bencherdev/ui/Truncate";
import {
	batch,
	createEffect,
	createMemo,
	createSignal,
	createUniqueId,
	For,
	type JSX,
	on,
	onCleanup,
	onMount,
	Show,
} from "solid-js";
import { useNarrow } from "../plot/narrow";
import type { Change, View } from "./changes";
import {
	draw,
	gapAt,
	lastSegment,
	MIXED,
	readPalette,
	rowAt,
	snapTo,
} from "./draw";
import type { Flame } from "./flame";
import { boxOf, holds, layoutOf, nodeUnder } from "./layout";
import { type Arrow, moveFrom } from "./moves";
import type { Opened } from "./open";
import { nodeOf, pathOf } from "./path";
import { foundText, nameOf, readoutOf, refusalText } from "./readout";
import { searchFor, widestMatch } from "./search";

export interface ProfileGraphProps {
	/** What `readProfile` answered; undefined while it reads, and the graph holds its frame. */
	opened: Opened | undefined;
	/** Whether a base was asked for, known before the read, so nothing moves after it. */
	compared: boolean;
	/** The zoomed frame's path, which the URL can hold; undefined for the whole profile. */
	zoom: string | undefined;
	onZoomChange: (zoom: string | undefined) => void;
	/** What a comparison compares; a profile with no base has one view. */
	view: View;
	onViewChange: (view: View) => void;
	/** What it calls the two, to say why one is not drawn. */
	names?: ProfileNames | undefined;
}

export interface ProfileNames {
	profile: string;
	base: string;
}

/** A profile, or a profile against its base, as a flame graph with its root at the top. */
const ProfileGraph = (props: ProfileGraphProps) => {
	const narrow = useNarrow();
	const refusal = () =>
		props.opened && "refusal" in props.opened
			? refusalText(
					props.opened.refusal,
					props.names?.profile ?? "This profile",
				)
			: undefined;
	return (
		<figure aria-label="Profile" style={FIGURE}>
			{/* On the page before it says anything, so that it is heard. */}
			<div aria-live="polite" style={refusal() ? REFUSED : HIDDEN}>
				{refusal()}
			</div>
			<Show when={!refusal()}>
				<Show
					when={
						props.opened !== undefined &&
						"flame" in props.opened &&
						props.opened
					}
					fallback={<Loading narrow={narrow()} compared={props.compared} />}
				>
					{(opened) => (
						<Graph
							{...props}
							flame={opened().flame}
							undrawn={undrawnOf(opened(), props.names)}
							narrow={narrow()}
						/>
					)}
				</Show>
			</Show>
		</figure>
	);
};

export default ProfileGraph;

/** Which of the two is not in the graph, and why. */
const undrawnOf = (
	{ base, profile }: Extract<Opened, { flame: Flame }>,
	names: ProfileNames | undefined,
) =>
	profile
		? refusalText(profile, names?.profile ?? "This profile")
		: base && refusalText(base, names?.base ?? "The base");

/** Each a row cut in half, so a graph that goes on below is seen to. */
const heightOf = (narrow: boolean) => (narrow ? 378 : 451);

const ratioOf = () => window.devicePixelRatio || 1;

interface FrameProps {
	narrow: boolean;
	compared: boolean;
	search: JSX.Element;
	/** What a search found, and what the colors say or why there is no base. */
	notes: JSX.Element;
	views: JSX.Element;
	buttons: JSX.Element;
	readout: JSX.Element;
	children: JSX.Element;
}

/** Where everything is, each row as tall before the read as after it. */
const Frame = (props: FrameProps) => (
	<>
		<div style={{ ...BAR, height: props.narrow ? BAR_NARROW : CONTROL }}>
			<div style={props.narrow ? { flex: "1 1 0" } : SEARCH}>
				{props.search}
			</div>
			<Show when={!props.narrow}>
				<div style={NOTES_IN_BAR}>{props.notes}</div>
			</Show>
			<Show when={props.compared}>{props.views}</Show>
		</div>
		<Show when={props.narrow}>
			<div style={NOTES}>{props.notes}</div>
		</Show>
		<div
			style={{
				position: "relative",
				// Two lines are as tall as the buttons beside them.
				"line-height": props.narrow
					? "calc(var(--spacing-11) / 2)"
					: "var(--spacing-5)",
			}}
		>
			<div style={BUTTONS}>{props.buttons}</div>
			{props.readout}
		</div>
		{props.children}
	</>
);

const Loading = (props: { narrow: boolean; compared: boolean }) => {
	const line = (width: string) => (
		<div style={LINE}>
			<Skeleton size="text" style={{ width }} />
		</div>
	);
	const block = (width: string) => (
		<Skeleton
			style={{
				width,
				"min-height": "0",
				height: props.narrow ? "var(--spacing-11)" : CONTROL,
			}}
		/>
	);
	return (
		<div role="img" aria-label="Loading the profile" style={FIGURE}>
			<Frame
				narrow={props.narrow}
				compared={props.compared}
				search={block("100%")}
				notes={
					<Show when={props.compared}>
						<span />
						<Skeleton
							size="text"
							style={{ width: "292px", "max-width": "100%" }}
						/>
					</Show>
				}
				views={block("104px")}
				buttons={block("132px")}
				readout={
					<>
						{line("30%")}
						{line("20%")}
						{line("40%")}
						<Show when={props.narrow && props.compared}>
							{line("30%")}
							{line("40%")}
						</Show>
					</>
				}
			>
				<Skeleton style={{ height: `${heightOf(props.narrow)}px` }} />
			</Frame>
		</div>
	);
};

const VIEWS = [
	{ value: "time", label: "Time" },
	{ value: "share", label: "Share" },
] as const;

const KEY: readonly { change: Change; sign: string; label: string }[] = [
	{ change: "more", sign: "+", label: "More" },
	{ change: "less", sign: "-", label: "Less" },
	{ change: "same", sign: "", label: "No clear change" },
	{ change: "same", sign: MIXED, label: "Mixed" },
];

interface GraphProps extends ProfileGraphProps {
	flame: Flame;
	undrawn: string | undefined;
	narrow: boolean;
}

const Graph = (props: GraphProps) => {
	const id = createUniqueId();
	const view = () => (props.flame.base ? props.view : "time");
	const rowHeight = () => (props.narrow ? 28 : 22);
	const height = () => heightOf(props.narrow);

	const zoomed = createMemo(() =>
		props.zoom === undefined ? 0 : (nodeOf(props.flame, props.zoom) ?? 0),
	);
	// Each zoom from inside the graph, so Escape goes back the way the reader came.
	const [came, setCame] = createSignal<readonly number[]>([]);
	const [selected, setSelected] = createSignal<number>();
	const [hovered, setHovered] = createSignal<number>();
	createEffect(
		on(
			() => props.flame,
			() =>
				batch(() => {
					setCame([]);
					setSelected(undefined);
					setHovered(undefined);
				}),
			{ defer: true },
		),
	);
	let asked: number | undefined;
	const goTo = (node: number) => {
		asked = node;
		props.onZoomChange(node === 0 ? undefined : pathOf(props.flame, node));
	};
	const zoomTo = (node: number) => {
		if (node !== zoomed()) {
			// Going to a caller is going out, so what it leaves is not on the way back.
			setCame(
				[...came(), zoomed()].filter(
					(each) => each !== node && holds(props.flame, each, node),
				),
			);
			goTo(node);
		}
	};
	const zoomOut = () => {
		if (zoomed() !== 0) {
			goTo(came().at(-1) ?? 0);
			setCame(came().slice(0, -1));
		}
	};

	const [typed, setTyped] = createSignal("");
	const found = createMemo(() => searchFor(props.flame, typed()));
	const foundLine = createMemo(() => {
		const matches = found();
		return matches && foundText(props.flame, view(), matches, zoomed());
	});

	const reading = createMemo(() => hovered() ?? selected() ?? zoomed());
	const readout = createMemo(() => readoutOf(props.flame, reading(), view()));

	const [said, setSaid] = createSignal<{ text: string }>();
	createEffect(
		on(
			zoomed,
			(node) =>
				setSaid({
					text:
						node === 0
							? "Whole profile"
							: `Zoomed to ${nameOf(props.flame, node)}, level ${props.flame.depth[node]}`,
				}),
			{ defer: true },
		),
	);

	const [width, setWidth] = createSignal(0);
	const measured = createMemo(() => width() > 0);
	const [top, setTop] = createSignal(0);
	const rows = createMemo(() =>
		measured() ? layoutOf(props.flame, view(), zoomed(), width()) : [],
	);
	const [palette, setPalette] = createSignal(readPalette());
	let scroller!: HTMLDivElement;
	let canvas!: HTMLCanvasElement;
	onMount(() => {
		const sizes = new ResizeObserver(() => setWidth(scroller.clientWidth));
		sizes.observe(scroller);
		setWidth(scroller.clientWidth);
		const themes = new MutationObserver(() => setPalette(readPalette()));
		themes.observe(document.documentElement, {
			attributes: true,
			attributeFilter: [THEME_ATTRIBUTE],
		});
		onCleanup(() => {
			sizes.disconnect();
			themes.disconnect();
		});
	});
	createEffect(() => {
		const ctx = canvas.getContext("2d");
		if (!ctx || !measured()) {
			return;
		}
		const ratio = ratioOf();
		canvas.width = Math.round(width() * ratio);
		canvas.height = Math.round(height() * ratio);
		draw(ctx, {
			flame: props.flame,
			view: view(),
			rows: rows(),
			zoomed: props.flame.depth[zoomed()] as number,
			found: found(),
			palette: palette(),
			width: width(),
			height: height(),
			top: top(),
			rowHeight: rowHeight(),
			ratio,
		});
	});

	/** Scrolls the graph by the least that brings the row at `depth` into it, with half of the next one where there is a next. */
	const showRow = (depth: number) => {
		scroller.scrollTop = Math.min(
			Math.max(scroller.scrollTop, (depth + 1.5) * rowHeight() - height()),
			(depth - 0.5) * rowHeight(),
		);
	};
	const zoomsIn = () => selected() !== undefined && selected() !== zoomed();
	const zoomsOut = () => zoomed() !== 0;
	createEffect(
		on(
			[zoomsIn, zoomsOut],
			() =>
				// Once every effect of the change has run, a button that the owner's move disabled would drop the focus it holds.
				queueMicrotask(() => {
					const held = document.activeElement;
					if (
						held?.matches(":disabled") &&
						scroller.closest("figure")?.contains(held)
					) {
						scroller.focus({ preventScroll: true });
					}
				}),
			{ defer: true },
		),
	);
	createEffect(
		on([zoomed, measured], ([node]) => {
			if (node !== asked) {
				// The owner moved the zoom, as Back does, so nothing here led to it.
				batch(() => {
					setCame([]);
					setSelected(undefined);
				});
			}
			asked = undefined;
			// Its callers are above it, the nearest one still in view.
			const depth = props.flame.depth[node] as number;
			scroller.scrollTop = (depth - 1.5) * rowHeight();
			const chosen = selected();
			if (chosen !== undefined) {
				showRow(props.flame.depth[chosen] as number);
			}
		}),
	);
	const select = (node: number) => {
		batch(() => {
			setHovered(undefined);
			setSelected(node);
		});
		showRow(props.flame.depth[node] as number);
	};
	/** Chooses the match that takes the most, and leaves the zoom only when it draws none. */
	const goToMatch = () => {
		const matches = found();
		const widest =
			matches && widestMatch(props.flame, view(), matches, zoomed());
		if (widest === undefined) {
			return;
		}
		if (
			!holds(props.flame, zoomed(), widest) &&
			!holds(props.flame, widest, zoomed())
		) {
			zoomTo(0);
		}
		select(widest);
	};

	const nodeAt = (event: PointerEvent | MouseEvent) => {
		const at = { top: top(), rowHeight: rowHeight(), ratio: ratioOf() };
		const row = rows()[rowAt(event.offsetY, at)];
		return row && nodeUnder(props.flame, view(), row, event.offsetX);
	};
	const onKeyDown = (event: KeyboardEvent) => {
		if (event.altKey || event.ctrlKey || event.metaKey) {
			return;
		}
		const from = selected() ?? zoomed();
		if (isArrow(event.key)) {
			select(moveFrom(props.flame, from, event.key, zoomed()));
		} else if (event.key === "Enter") {
			zoomTo(from);
		} else if (event.key === "Escape" && zoomed() !== 0) {
			zoomOut();
		} else {
			return;
		}
		event.preventDefault();
	};
	let touched = false;

	/** Where a node's box is drawn, on the same device pixels. */
	const placeOf = (node: number) => {
		const box = boxOf(props.flame, view(), zoomed(), width(), node);
		if (!box) {
			return undefined;
		}
		const snap = (x: number) => snapTo(x, ratioOf());
		const gap = gapAt(ratioOf());
		const depth = props.flame.depth[node] as number;
		const y = (row: number) => snap(row * rowHeight() - top());
		const left = snap(box.left);
		return {
			left,
			// A frame too narrow to see is still shown where it is.
			width: Math.max(snap(box.left + box.width) - left - gap, snap(3)),
			top: y(depth) + top(),
			height: y(depth + 1) - gap - y(depth),
		};
	};
	const outline = (node: number | undefined, thickness: number) => (
		<Show when={node !== undefined && placeOf(node)}>
			{(place) => (
				<div
					style={{
						position: "absolute",
						left: `${place().left}px`,
						width: `${place().width}px`,
						top: `${place().top}px`,
						height: `${place().height}px`,
						// Not the focus color, an orange that a frame taking more time would hide.
						"box-shadow": `inset 0 0 0 ${snapTo(thickness, ratioOf())}px var(--color-text-primary)`,
						"pointer-events": "none",
					}}
				/>
			)}
		</Show>
	);

	const change = () => (
		<Show when={readout().change}>
			{(found) => (
				<span style={FACT}>
					<span aria-hidden="true" style={swatch(found().kind)}>
						{KEY.find((each) => each.change === found().kind)?.sign}
					</span>{" "}
					{found().text}
				</span>
			)}
		</Show>
	);

	return (
		<Frame
			narrow={props.narrow}
			compared={props.compared}
			search={
				<TextInput
					type="search"
					size="sm"
					placeholder="Search"
					aria-label="Search frames by name"
					value={typed()}
					onInput={(event) => setTyped(event.currentTarget.value)}
					onKeyDown={(event) => {
						if (event.key === "Enter" && !event.isComposing) {
							goToMatch();
						}
					}}
				/>
			}
			notes={
				<>
					<span aria-live="polite" style={foundLine() ? FOUND : NOTE}>
						{foundLine()}
					</span>
					<Show
						when={props.flame.base}
						fallback={
							<Show when={props.undrawn}>
								<span style={NOTE}>{props.undrawn}</span>
							</Show>
						}
					>
						<ul style={props.narrow ? LEGEND_NARROW : LEGEND}>
							<For each={KEY}>
								{({ change, sign, label }) => (
									<li style={LEGEND_ITEM}>
										<span aria-hidden="true" style={swatch(change)}>
											{sign}
										</span>
										{label}
									</li>
								)}
							</For>
						</ul>
					</Show>
				</>
			}
			views={
				<Show when={props.flame.base}>
					<Segmented
						name={`${id}-view`}
						aria-label="Compare by"
						options={VIEWS}
						value={view()}
						onChange={props.onViewChange}
					/>
				</Show>
			}
			buttons={
				<>
					<Button
						size="sm"
						disabled={!zoomsIn()}
						onClick={() => {
							zoomTo(selected() ?? 0);
							// The button may be disabled now, and would drop the focus.
							scroller.focus({ preventScroll: true });
						}}
					>
						Zoom
					</Button>
					<Button
						size="sm"
						disabled={!zoomsOut()}
						onClick={() => {
							zoomOut();
							scroller.focus({ preventScroll: true });
						}}
					>
						Zoom out
					</Button>
				</>
			}
			readout={
				<div
					role="status"
					aria-live={hovered() === undefined ? "polite" : "off"}
				>
					{/* Each on a line and in a direction of its own, so no name moves what is beside it. */}
					<div style={LINE}>
						<Name
							frame={reading()}
							text={readout().name}
							still={hovered() === undefined}
						/>
					</div>
					<div style={LINE}>
						<bdi dir="ltr" style={PLACE}>
							<Truncate text={readout().place ?? "\u00a0"} tail />
						</bdi>
					</div>
					{/* Another element for each frame, so one that reads the same is heard too. */}
					<For each={[reading()]}>
						{() => (
							<div style={props.narrow && props.compared ? FACTS_APART : FACTS}>
								<b style={FACT}>{readout().time}</b>{" "}
								<span style={FACT}>{readout().share}</span> {change()}
							</div>
						)}
					</For>
				</div>
			}
		>
			<span id={`${id}-keys`} style={HIDDEN}>
				Up goes to the caller, Down to the widest call, Left and Right to the
				frame beside, Enter zooms in, and Escape zooms out.
			</span>
			<span aria-live="polite" style={HIDDEN}>
				{/* Another element each time, so the same words are heard again. */}
				<Show when={said()} keyed>
					{({ text }) => <span>{text}</span>}
				</Show>
			</span>
			{/* A widget, so that a screen reader hands it the keys it takes. */}
			<div
				ref={scroller}
				role="application"
				aria-roledescription="flame graph"
				aria-label="Flame graph"
				aria-describedby={`${id}-keys`}
				// biome-ignore lint/a11y/noNoninteractiveTabindex: a widget that takes the keys has to take the focus
				tabindex="0"
				style={{ ...AREA, height: `${height()}px` }}
				onScroll={() => setTop(scroller.scrollTop)}
				onKeyDown={onKeyDown}
				onFocus={() => {
					if (selected() === undefined && scroller.matches(":focus-visible")) {
						setSelected(zoomed());
					}
				}}
			>
				<div
					style={{
						position: "relative",
						height: `${Math.max(rows().length * rowHeight(), height())}px`,
					}}
				>
					<canvas
						ref={canvas}
						style={{
							position: "sticky",
							top: "0",
							width: "100%",
							height: `${height()}px`,
							cursor: hovered() === undefined ? undefined : "pointer",
						}}
						onPointerDown={(event) => {
							touched = event.pointerType !== "mouse";
						}}
						onPointerMove={(event) => {
							if (event.pointerType === "mouse") {
								setHovered(nodeAt(event));
							}
						}}
						onPointerLeave={() => setHovered(undefined)}
						onClick={(event) => {
							const node = nodeAt(event);
							if (node === undefined) {
								return;
							}
							select(node);
							// A finger covers what it presses, so it reads first and the button zooms.
							if (!touched) {
								zoomTo(node);
							}
						}}
					/>
					{outline(selected(), 2)}
					{outline(hovered(), 1)}
				</div>
			</div>
		</Frame>
	);
};

/**
 * A frame's name, which a press opens, whole, over what is below it. Open, it
 * holds the focus, and it closes when the focus goes, which may be to a button
 * it covers. One element for every frame, so a frame the mouse passes over
 * does not take the focus from it.
 */
const Name = (props: {
	frame: number;
	text: string;
	/** Whether no mouse passes over the graph, whose every frame would bring a button. */
	still: boolean;
}) => {
	const signal = createSignal(false);
	const [open, setOpen] = signal;
	// The name of another frame starts closed.
	createEffect(
		on(
			() => props.frame,
			() => setOpen(false),
			{ defer: true },
		),
	);
	const tail = () => {
		const segment = lastSegment(props.text);
		return segment === props.text || segment;
	};
	const onBlur = (event: FocusEvent) => {
		if (document.activeElement !== event.target) {
			setOpen(false);
		} else {
			// Another window has the focus, and the name keeps its place in this one.
			event.stopPropagation();
		}
	};
	return (
		<bdi
			// Before the button hears it, which would let itself go.
			ref={(name) => name.addEventListener("blur", onBlur, true)}
			dir="ltr"
			style={open() ? WHOLE_NAME : NAME}
			onMouseDown={(event) => {
				// Where a press on a button takes the focus, it would close the name, and the click open it again.
				if (open()) {
					event.preventDefault();
				}
			}}
			onClick={(event) => {
				// Not every browser focuses what a mouse presses.
				if (open()) {
					event.currentTarget
						.querySelector("button")
						?.focus({ preventScroll: true });
				}
			}}
			onKeyDown={(event) => {
				if (open() && event.key === "Escape") {
					event.preventDefault();
					setOpen(false);
				}
			}}
		>
			<Truncate
				text={props.text}
				tail={tail()}
				reveal={props.still}
				open={signal}
			/>
		</bdi>
	);
};

const isArrow = (key: string): key is Arrow =>
	key === "ArrowUp" ||
	key === "ArrowDown" ||
	key === "ArrowLeft" ||
	key === "ArrowRight";

// Styled here, since a stylesheet of its own would block the first paint of every page that can load this.
const FIGURE = {
	display: "flex",
	"flex-direction": "column",
	gap: "var(--spacing-2)",
	"min-width": "0",
	margin: "0",
	"font-size": "var(--font-size-sm)",
} as const;
const CONTROL = "var(--size-element-sm)";
/** A touch target, and the border around two of them. */
const BAR_NARROW = "calc(var(--spacing-11) + 2 * var(--border-width))";
const BAR = {
	display: "flex",
	"align-items": "center",
	gap: "var(--spacing-2) var(--spacing-4)",
} as const;
const SEARCH = { flex: "0 1 280px" } as const;
/** One row in the room of two notes: where both do not fit, the second wraps out of sight. */
const NOTES = {
	display: "flex",
	"flex-wrap": "wrap",
	height: "var(--spacing-5)",
	"line-height": "var(--spacing-5)",
	overflow: "hidden",
} as const;
const NOTES_IN_BAR = {
	...NOTES,
	flex: "1 1 0",
	// The search box gives way before the longer note does.
	"min-width": "min-content",
	"justify-content": "space-between",
} as const;
const QUIET = {
	color: "var(--color-text-muted)",
	"font-size": "var(--font-size-xs)",
} as const;
const CUT = {
	overflow: "hidden",
	"text-overflow": "ellipsis",
	"white-space": "nowrap",
} as const;
const NOTE = { ...QUIET, ...CUT } as const;
const FOUND = { ...NOTE, "margin-right": "var(--spacing-4)" } as const;
const LINE = {
	// Beside the buttons, and as tall with nothing in it.
	display: "flow-root",
	height: "1lh",
} as const;
const LEGEND = {
	...QUIET,
	display: "flex",
	flex: "none",
	gap: "var(--spacing-3)",
	padding: "0",
	"list-style": "none",
	"white-space": "nowrap",
} as const;
/** What it has no room for wraps out of sight, the last first. */
const LEGEND_NARROW = {
	...LEGEND,
	flex: "0 1 auto",
	"flex-wrap": "wrap",
	height: "var(--spacing-5)",
	overflow: "hidden",
} as const;
const LEGEND_ITEM = {
	display: "inline-flex",
	"align-items": "center",
	gap: "var(--spacing-1)",
} as const;
const BUTTONS = {
	display: "flex",
	float: "right",
	gap: "var(--spacing-2)",
	"margin-left": "var(--spacing-3)",
} as const;
const PLACE = {
	display: "flex",
	"min-width": "0",
	color: "var(--color-text-secondary)",
} as const;
const NAME = {
	display: "flex",
	"min-width": "0",
	"font-family": "var(--font-family-code)",
	"font-weight": "var(--font-weight-semibold)",
} as const;
const WHOLE_NAME = {
	...NAME,
	"align-items": "start",
	position: "absolute",
	"z-index": "1",
	inset: "calc(-1 * var(--spacing-1)) 0 auto",
	// So what it covers, it covers whole.
	"min-height": "calc(100% + 2 * var(--spacing-1))",
	"max-height": "50vh",
	overflow: "auto",
	padding: "var(--spacing-1)",
	border: "var(--border-width) solid var(--color-border-emphasized)",
	"border-radius": "var(--radius-inner)",
	background: "var(--color-background-surface)",
	"box-shadow": "var(--shadow-med)",
} as const;
const FACTS = {
	...LINE,
	display: "flex",
	gap: "var(--spacing-4)",
	"font-variant-numeric": "tabular-nums",
} as const;
/** A phone has no room for two facts of a comparison side by side. */
const FACTS_APART = {
	...FACTS,
	"flex-direction": "column",
	gap: "0",
	height: "3lh",
} as const;
const FACT = { ...CUT, height: "1lh" } as const;
const HIDDEN = {
	position: "absolute",
	width: "1px",
	height: "1px",
	overflow: "hidden",
	"clip-path": "inset(50%)",
	"white-space": "nowrap",
} as const;
const REFUSED = {
	padding: "var(--spacing-8) var(--spacing-4)",
	"border-radius": "var(--radius-inner)",
	background: "var(--color-background-plot)",
	"text-align": "center",
	"font-weight": "var(--font-weight-medium)",
} as const;
const AREA = {
	overflow: "hidden auto",
	"border-radius": "var(--radius-inner)",
	background: "var(--color-background-plot)",
} as const;

const FILLS: Readonly<Record<Change, string>> = {
	more: "var(--color-more)",
	less: "var(--color-less)",
	same: "var(--color-same)",
};

const swatch = (change: Change): JSX.CSSProperties => ({
	display: "inline-flex",
	"align-items": "center",
	"justify-content": "center",
	width: "14px",
	height: "14px",
	"border-radius": "3px",
	background: FILLS[change],
	// The browser draws it, and no fill, where the reader forces their own colors.
	border: `1px solid ${change === "same" ? "var(--color-same-edge)" : "transparent"}`,
	color:
		change === "same" ? "var(--color-text-primary)" : "var(--color-on-accent)",
	"font-family": "var(--font-family-code)",
	"font-size": "var(--font-size-xs)",
	"line-height": "1",
	// With no sign in it, it would else sit on the baseline by its edge.
	"vertical-align": "middle",
});
