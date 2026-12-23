import Truncate from "@bencherdev/ui/Truncate";
import { useQueryClient } from "@tanstack/solid-query";
import { Show, createSignal } from "solid-js";
import type { MeasureBetter, Scale } from "../../types/bencher";
import { createPress } from "../press";
import { useProject } from "../project";
import { failureOf } from "../settings/failure";

/** A measure's field as the API takes it, `null` where it goes back to what a new measure has. */
type Change = { better: MeasureBetter | null } | { scale: Scale | null };

/**
 * Saves a field of a measure. Changes reach the API in the order they were
 * made, but for those another document leaves no time for, which go at once.
 * A refusal shows again what the API last confirmed, once no press is on its
 * way to a control.
 */
export const createSaves = (measure: string) => {
	const { api, slug } = useProject();
	const client = useQueryClient();
	const project = slug();
	const press = createPress();
	const [failure, setFailure] = createSignal("");
	let queue: Promise<unknown> | undefined;
	let showConfirmed = () => {};
	return {
		press,
		failure,
		/** Sends a change, which `show` puts back on the page if a later one is refused. */
		save: (change: Change, show: () => void) => {
			setFailure("");
			const turn = Promise.race([queue, press.left()]);
			const sent: Promise<unknown> = turn.then(async () => {
				try {
					await api.send(
						"PATCH",
						`/v0/projects/${encodeURIComponent(project)}/measures/${measure}`,
						change,
						{ keepalive: true },
					);
					showConfirmed = show;
					// Every page of the project that prints the measure's values reads it again.
					client.invalidateQueries({
						predicate: ({ queryKey }) =>
							queryKey[0] === "console" && queryKey[2] === project,
					});
				} catch (error) {
					await press.ended();
					// A later change is on its way and says what the page shows.
					if (queue === sent) {
						showConfirmed();
						setFailure(failureOf(error, "Not changed"));
					}
				}
				if (queue === sent) {
					queue = undefined;
				}
			});
			queue = sent;
		},
		/** Takes what the API has, which `show` puts back, unless a change is on its way: whether it did. */
		confirm: (show: () => void) => {
			if (queue) {
				return false;
			}
			showConfirmed = show;
			return true;
		},
	};
};

export type Saves = ReturnType<typeof createSaves>;

export const NotChanged = (props: { failure: string }) => (
	<Show when={props.failure}>
		<p class="ferror" role="alert">
			<Truncate text={props.failure} reveal />
		</p>
	</Show>
);
