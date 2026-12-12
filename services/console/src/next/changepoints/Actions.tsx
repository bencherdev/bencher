import { Match, Show, Switch } from "solid-js";
import { formatDate } from "../plot/format";

/** Bencher records no reason, and a replaced branch head is the only one. */
export const SILENCED = "Silenced: branch head replaced";

/** A changepoint row's own controls: Dismiss while active, its status and Restore once dismissed, and why when the server changed it. */
const ChangepointActions = (props: {
	/** The line, as its row names it. */
	name: string;
	status: string;
	/** Changed on this page, while the reader stays. */
	justNow: boolean;
	/** When the changepoint last changed status. */
	modified: number;
	/** Without them the reader cannot change the changepoint's status. */
	onDismiss?: (() => void) | undefined;
	onRestore?: (() => void) | undefined;
}) => {
	// A control that gives way to another, pressed or rolled back, hands it the focus rather than dropping it to the page.
	let pressed = false;
	let shown: HTMLButtonElement | undefined;
	const handOn = (button: HTMLButtonElement) => {
		const held = shown !== undefined && document.activeElement === shown;
		shown = button;
		if (pressed || held) {
			pressed = false;
			queueMicrotask(() => button.focus());
		}
	};
	return (
		<Switch>
			<Match when={props.status === "active"}>
				<Show
					when={props.onDismiss}
					fallback={<span class="lr-state">Active</span>}
				>
					{(dismiss) => (
						<button
							ref={handOn}
							type="button"
							class="lnk"
							aria-label={`Dismiss the changepoint on ${props.name}`}
							onClick={() => {
								pressed = true;
								dismiss()();
							}}
						>
							Dismiss
						</button>
					)}
				</Show>
			</Match>
			<Match when={props.status === "dismissed"}>
				<span class="lr-state">
					{props.justNow
						? "Dismissed just now"
						: `Dismissed ${formatDate(props.modified)}`}
				</span>
				<Show when={props.onRestore}>
					{(restore) => (
						<>
							<span class="dotsep" aria-hidden="true">
								·
							</span>
							<button
								ref={handOn}
								type="button"
								class="lnk lr-quiet"
								aria-label={`Restore the changepoint on ${props.name}`}
								onClick={() => {
									pressed = true;
									restore()();
								}}
							>
								Restore
							</button>
						</>
					)}
				</Show>
			</Match>
			<Match when={props.status === "silenced"}>
				<span class="lr-state">{SILENCED}</span>
			</Match>
			<Match when={props.status === "withdrawn"}>
				<span class="lr-state">Withdrawn {formatDate(props.modified)}</span>
			</Match>
		</Switch>
	);
};

export default ChangepointActions;
