import { Match, Show, Switch } from "solid-js";
import Block from "./Block";
import KeyBox from "./KeyBox";
import NeedsPush from "./NeedsPush";
import type { SetupSteps } from "./query";
import { KEY_NAME, STORE_KEY } from "./steps";

/** The key that the page just made, once, and what stores it. The command comes first, since it asks for the key. */
const Key = (props: {
	provider: SetupSteps["provider"];
	value: string;
	/** Whether the reader can store it, and not only somebody who can push. */
	stores: boolean;
	/** Where the reader invites somebody who can push, unless the page has that elsewhere. */
	invite: string | undefined;
	/** Whether to copy what comes first is the page's one primary action. */
	primary: boolean;
}) => (
	<>
		<Switch
			fallback={
				<Block
					number={1}
					title="Secret name"
					text={KEY_NAME}
					primary={props.primary}
				/>
			}
		>
			<Match when={!props.stores}>
				<NeedsPush title="Secret" text={KEY_NAME} invite={props.invite} />
			</Match>
			<Match when={STORE_KEY[props.provider]}>
				{(command) => (
					<Block
						number={1}
						title="Terminal"
						text={command()}
						primary={props.primary}
					/>
				)}
			</Match>
		</Switch>
		<KeyBox
			number={props.stores ? 2 : 1}
			value={props.value}
			primary={props.primary && !props.stores}
		/>
		<Show when={props.provider === "other"}>
			<div class="pu-docs">
				<span class="muted">Docs:</span>
				<a href="/docs/guides/track-benchmarks/">Track benchmarks in CI</a>
			</div>
		</Show>
	</>
);

export default Key;
