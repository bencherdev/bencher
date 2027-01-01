import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Skeleton from "@bencherdev/ui/Skeleton";
import { type ComponentProps, Match, Switch, createSignal } from "solid-js";
import Block from "./Block";
import type Hand from "./Hand";
import NeedsPush from "./NeedsPush";
import { type Server, installCommand } from "./prompt";

/**
 * The commands of By hand. They bring the docs' files, so they load once a
 * reader opens them. What they share with the page they take from here: a
 * module that both import would leave the page's file for one of its own.
 */
const LazyHand = (
	props: Omit<ComponentProps<typeof Hand>, "parts" | "server"> & {
		server: Server;
	},
) => {
	const [View, setView] = createSignal<typeof Hand>();
	const [isMissed, setMissed] = createSignal(false);
	const load = () => {
		setMissed(false);
		import("./Hand")
			.then(({ default: view }) => setView(() => view))
			.catch(() => setMissed(true));
	};
	load();
	return (
		<Switch fallback={<Skeleton size="card" />}>
			<Match when={View()} keyed>
				{(View) => (
					<View
						{...props}
						server={{
							api: props.server.api,
							install: installCommand(props.server),
						}}
						parts={{ Block, NeedsPush, NotLoaded }}
					/>
				)}
			</Match>
			<Match when={isMissed()}>
				<NotLoaded onRetry={load} />
			</Match>
		</Switch>
	);
};

export default LazyHand;

/** What the commands need did not come. */
const NotLoaded = (props: { onRetry: () => void }) => (
	<Banner status="error" role="alert" class="load-error">
		<span class="grow">The commands did not load</span>
		<Button size="sm" onClick={() => props.onRetry()}>
			Retry
		</Button>
	</Banner>
);
