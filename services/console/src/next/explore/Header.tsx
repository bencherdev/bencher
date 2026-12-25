import Button from "@bencherdev/ui/Button";
import Heading from "@bencherdev/ui/Heading";
import Truncate from "@bencherdev/ui/Truncate";
import { type JSX, Show } from "solid-js";
import Share, { type Copied } from "./Share";

export interface Confirmation {
	/** What happened, such as "Pinned". */
	text: string;
	title: string;
	window: string;
	/** An edit has passed it by, and only its place is left. */
	idle?: boolean;
}

const PinIcon = () => (
	<svg
		viewBox="0 0 24 24"
		width="14"
		height="14"
		fill="none"
		stroke="currentColor"
		stroke-width="2"
		stroke-linecap="round"
		stroke-linejoin="round"
		aria-hidden="true"
	>
		<path d="M9 4h6l-1 6 3 3v2H7v-2l3-3z" />
		<path d="M12 15v6" />
	</svg>
);

/** What the query is, an unsaved plot or a pin, and what the reader can do with it. */
const Header = (props: {
	/** The pin the query edits, by its title; none for an unsaved plot. */
	pinned: string | undefined;
	plotsHref: string;
	dirty: boolean;
	/** A field below is being typed in, so what comes and goes here holds its place. */
	steady?: boolean | undefined;
	/** Where an unsaved plot came from, under its eyebrow. */
	source: JSX.Element;
	/** The shell has said what the reader may do, so the actions draw once. */
	ready: boolean;
	/** The reader may pin and save. */
	canPin: boolean;
	/** The project keeps as many pins as it may. */
	full: boolean;
	hasLines: boolean;
	working: boolean;
	/** The project is public, so Share offers its embed. */
	embeddable: boolean;
	copied: Copied | undefined;
	confirmation: Confirmation | undefined;
	onCopy: (what: Copied) => void;
	onPin: () => void;
	onUndo: () => void;
	onEdit: () => void;
	onDiscard: () => void;
	onSave: () => void;
	onSaveNew: () => void;
}) => {
	const Shared = () => (
		<Share
			embeddable={props.embeddable}
			hasPublicLink
			copied={props.copied}
			disabled={!props.hasLines}
			onCopy={(what) => props.onCopy(what)}
		/>
	);
	return (
		<>
			<div class="ex-head">
				<Show
					when={props.pinned}
					fallback={
						<div class="ex-title">
							<h1 class="eyebrow ex-eyebrow">Unsaved plot</h1>
							<p class="muted sm">{props.source}</p>
						</div>
					}
				>
					{(title) => (
						<div class="ex-title">
							<div class="crumb-line">
								<a href={props.plotsHref}>Plots</a>
								<span aria-hidden="true">/</span>
							</div>
							<Heading level={1} size="lg">
								<Truncate text={title()} reveal />
							</Heading>
							<Show when={props.dirty || props.steady}>
								<span class="ex-pill" classList={{ "ex-idle": !props.dirty }}>
									Unsaved changes
								</span>
							</Show>
						</div>
					)}
				</Show>
				<span class="spacer" />
				<div class="btnrow ex-actions">
					<Show when={props.ready}>
						<Show
							when={props.pinned}
							fallback={
								<>
									<Shared />
									<Show when={props.canPin}>
										<Button
											size="sm"
											variant="primary"
											disabled={!props.hasLines || props.working || props.full}
											onClick={() => props.onPin()}
										>
											<PinIcon />
											{props.full ? "Plots is full" : "Pin to Plots"}
										</Button>
									</Show>
								</>
							}
						>
							<Show when={props.canPin}>
								<Button
									size="sm"
									disabled={!props.dirty || props.working}
									onClick={() => props.onDiscard()}
								>
									Discard
								</Button>
								<Button
									size="sm"
									disabled={!props.hasLines || props.working || props.full}
									onClick={() => props.onSaveNew()}
								>
									Save as new
								</Button>
								<Button
									size="sm"
									variant="primary"
									disabled={!props.dirty || props.working}
									onClick={() => props.onSave()}
								>
									Save
								</Button>
							</Show>
							<Shared />
						</Show>
					</Show>
				</div>
			</div>
			<Show when={props.confirmation}>
				{(confirmation) => (
					<p
						class="ex-confirm"
						classList={{ "ex-idle": confirmation().idle }}
						role="status"
					>
						<svg
							viewBox="0 0 24 24"
							width="14"
							height="14"
							fill="none"
							stroke="currentColor"
							stroke-width="2.6"
							stroke-linecap="round"
							stroke-linejoin="round"
							aria-hidden="true"
						>
							<path d="M5 12.5l4.5 4.5L19 7.5" />
						</svg>
						<span class="grow">
							{confirmation().text} <b>"{confirmation().title}"</b> ·{" "}
							{confirmation().window}
						</span>
						<button type="button" class="lnk" onClick={() => props.onUndo()}>
							Undo
						</button>
						<button type="button" class="lnk" onClick={() => props.onEdit()}>
							Edit
						</button>
						<a class="lnk" href={props.plotsHref}>
							Open Plots
						</a>
					</p>
				)}
			</Show>
		</>
	);
};

export default Header;
