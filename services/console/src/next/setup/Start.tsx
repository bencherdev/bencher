import { For, type JSX, Match, Switch } from "solid-js";
import Block from "./Block";
import {
	type Server,
	hostsOf,
	initCommand,
	installCommand,
	setupPrompt,
} from "./prompt";
import { type Row, todoRow } from "./steps";
import Tabs, { type Way } from "./Tabs";

/** The steps of a setup that nobody has approved. The approval names the repository, so its step comes with it. */
export const BEFORE: Row[] = [
	{
		step: "approved",
		name: "Approved",
		mark: "ask",
		data: [],
		state: { kind: "text", text: "Not approved" },
		actions: [],
	},
	todoRow("baseline"),
	todoRow("pull_request"),
	todoRow("checked"),
];

/** What leads to the approval: a prompt for the reader's agent, or the commands. */
const Start = (props: {
	server: Server;
	/** The project's slug, if there is one. */
	project?: string;
	way: Way;
	onWay: (way: Way) => void;
	/** What By hand has in place of the commands. */
	hand?: JSX.Element;
}) => (
	<Tabs way={props.way} onWay={props.onWay}>
		<Switch>
			<Match when={props.way === "agent"}>
				<Block
					title="Prompt"
					text={setupPrompt(props.server, props.project)}
					primary
				/>
			</Match>
			<Match when={props.hand}>{(hand) => hand()}</Match>
			<Match when={props.way === "hand"}>
				<Block
					number={1}
					title="Install the CLI"
					text={installCommand(props.server)}
				/>
				<Block
					number={2}
					title="Approve"
					text={initCommand(props.server, props.project)}
				/>
				<div class="pu-step">
					<h2 class="seclabel">Hosts</h2>
					<dl class="su-hosts">
						<For each={Object.entries(hostsOf(props.server))}>
							{([name, host]) => (
								<div class="kv">
									<dt>{name}</dt>
									<dd class="mono">{host}</dd>
								</div>
							)}
						</For>
					</dl>
				</div>
			</Match>
		</Switch>
	</Tabs>
);

export default Start;
