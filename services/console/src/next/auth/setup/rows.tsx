import { type JSX, Show } from "solid-js";

/** The device that asks, by its hostname. */
export const Device = (props: { name: string | undefined }) => (
	<div class="kv">
		<dt>device</dt>
		<dd class="mono">{props.name}</dd>
	</div>
);

/** A name over its line, as tall as a select over its line. */
export const Fact = (props: {
	label: string;
	name: string;
	line: string | undefined;
}) => (
	<div class="kv su-row">
		<dt>{props.label}</dt>
		<dd>
			<div class="su-fact" data-of="name">
				<span class="mono">{props.name}</span>
			</div>
			<span class="su-sub">{props.line}</span>
		</dd>
	</div>
);

/** A row whose control has a line under it, and that says when it waits for the person. */
export const Row = (props: {
	label: string;
	needs?: boolean;
	children: JSX.Element;
}) => (
	<div class="kv su-row">
		<dt>
			{props.label}
			<Show when={props.needs}>
				<span class="su-need">Choose</span>
			</Show>
		</dt>
		<dd>{props.children}</dd>
	</div>
);

// The scope's own words, by value: importing them would split the consent page's chunk.
export const AS_YOU = "Act as you, without server admin";

/** What the approval lets the CLI do, and the repository's jobs if it gives them access. */
export const Can = (props: { ci?: string | undefined }) => (
	<div class="kv su-can">
		<dt>can</dt>
		<dd>
			<ul>
				<li>{AS_YOU}</li>
				<Show when={props.ci}>
					{(repository) => (
						<li>Send runs from {repository()} in GitHub Actions</li>
					)}
				</Show>
			</ul>
		</dd>
	</div>
);
