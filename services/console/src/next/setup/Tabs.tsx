import { For, type JSX, createUniqueId } from "solid-js";

/** The two ways to go on with a setup. */
export type Way = "agent" | "hand";

const WAYS: readonly { way: Way; label: string }[] = [
	{ way: "agent", label: "With your agent" },
	{ way: "hand", label: "By hand" },
];

/** With your agent and By hand, with the panel of the one that the reader chose. */
const Tabs = (props: {
	way: Way;
	/** The one way that is left, if the other has nothing to offer. */
	only?: Way | undefined;
	onWay: (way: Way) => void;
	children: JSX.Element;
}) => {
	const id = createUniqueId();
	const tabs: Partial<Record<Way, HTMLButtonElement>> = {};
	const move = (event: KeyboardEvent) => {
		if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
			event.preventDefault();
			const other = props.way === "agent" ? "hand" : "agent";
			props.onWay(other);
			tabs[other]?.focus();
		}
	};
	return (
		<>
			<div class="su-tabs" role="tablist" aria-label="Setup">
				<For each={WAYS.filter(({ way }) => (props.only ?? way) === way)}>
					{({ way, label }) => (
						<button
							type="button"
							role="tab"
							class="su-tab"
							id={`${id}-${way}`}
							aria-selected={props.way === way}
							aria-controls={`${id}-panel`}
							tabIndex={props.way === way ? 0 : -1}
							ref={(element) => {
								tabs[way] = element;
							}}
							onClick={() => props.onWay(way)}
							onKeyDown={move}
						>
							{label}
						</button>
					)}
				</For>
			</div>
			<div
				class="su-panel"
				role="tabpanel"
				id={`${id}-panel`}
				aria-labelledby={`${id}-${props.way}`}
			>
				{props.children}
			</div>
		</>
	);
};

export default Tabs;
