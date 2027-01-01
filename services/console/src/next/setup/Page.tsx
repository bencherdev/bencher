import Heading from "@bencherdev/ui/Heading";
import Icon from "@bencherdev/ui/Icon";
import { type JSX, Show } from "solid-js";
import { Pulse } from "./Steps";

/** The setup page: its head, the steps, and beside them what the setup needs now. */
const Page = (props: {
	/** The repository or the project, above the title. */
	name?: string | undefined;
	title?: string;
	/** Whether to keep the room of a project's tab row, for a page that a project's takes over. */
	room?: boolean;
	steps?: JSX.Element;
	children: JSX.Element;
}) => (
	<main class="page" classList={{ "su-room": props.room === true }}>
		<section class="pu-setup su-page" aria-labelledby="su-title">
			<div class="pu-intro">
				<Show when={props.name}>
					{(name) => (
						<div class="eyebrow">
							<span class="as-typed">{name()}</span>
						</div>
					)}
				</Show>
				<Heading level={1} size="xl" id="su-title">
					{props.title ?? "Set up Bencher"}
				</Heading>
			</div>
			<Show
				when={props.steps}
				fallback={<div class="su-alone">{props.children}</div>}
			>
				{(steps) => (
					<div class="su-cols">
						{steps()}
						<div class="su-now">{props.children}</div>
					</div>
				)}
			</Show>
		</section>
	</main>
);

export default Page;

export const ReadOnly = () => (
	<p class="ro-note">
		<Icon name="read-only" />
		Read only
	</p>
);

/** What the page waits for. */
export const Wait = (props: { text: string }) => (
	<div class="pu-wait su-wait">
		<Pulse />
		<span role="status">{props.text}</span>
	</div>
);
