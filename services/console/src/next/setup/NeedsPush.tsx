import { Show } from "solid-js";
import { Tag } from "./Steps";

/** What GitHub lets only somebody else do, who can push. */
const NeedsPush = (props: {
	title: string;
	/** What it is about, if its title does not say it. */
	text?: string | undefined;
	/** Where the reader invites them, unless the page has that elsewhere. */
	invite?: string | undefined;
}) => (
	<div class="su-line">
		<span>{props.title}</span>
		<Show when={props.text}>
			{(text) => <span class="mono">{text()}</span>}
		</Show>
		<Tag tone="yellow">Needs push access</Tag>
		<Show when={props.invite}>
			{(href) => (
				<>
					<span class="spacer" />
					<a href={href()}>Invite</a>
				</>
			)}
		</Show>
	</div>
);

export default NeedsPush;
