import { useQueryClient } from "@tanstack/solid-query";
import { createSignal } from "solid-js";
import type { JsonConsoleProject } from "../../types/bencher";
import { useProject } from "../project";
import { consoleProjectQuery } from "../queries";

/** The statuses a user may move a changepoint between. */
export type Settable = "active" | "dismissed";

/**
 * Dismiss and Restore on one changepoint at a time: shown at once with the
 * badge's count, and put back if the API refuses. The status a page shows is
 * `status` over its data's.
 */
export const useChangepointChange = () => {
	const { api, slug } = useProject();
	const client = useQueryClient();
	const [statuses, setStatuses] = createSignal<ReadonlyMap<string, Settable>>(
		new Map(),
	);
	/** The changepoint whose last change did not go through. */
	const [refused, setRefused] = createSignal<string>();
	const [pending, setPending] = createSignal(0);
	// Each changepoint's newest change, so an older one that fails puts back nothing a newer one set.
	const newest = new Map<string, number>();
	let requests = 0;
	const set = (uuid: string, value: Settable | undefined) => {
		const next = new Map(statuses());
		if (value) {
			next.set(uuid, value);
		} else {
			next.delete(uuid);
		}
		setStatuses(next);
	};
	const moveBadge = (from: string, to: string) =>
		moveActive(
			client,
			consoleProjectQuery(api, slug()).queryKey,
			activeDelta(from, to),
		);
	/**
	 * Show `next` on the changepoint at once, its status shown until now `from`,
	 * and ask the API; `view` is the list the change was made in, if any. Resolves
	 * to whether the API took it.
	 */
	const change = async (
		uuid: string,
		from: string,
		next: Settable,
		view?: string,
	) => {
		const request = ++requests;
		newest.set(uuid, request);
		const before = statuses().get(uuid);
		const shown = before ?? from;
		set(uuid, next);
		setRefused(undefined);
		moveBadge(shown, next);
		setPending(pending() + 1);
		try {
			await api.send(
				"PATCH",
				`/v0/projects/${encodeURIComponent(slug())}/changepoints/${encodeURIComponent(uuid)}`,
				{ status: next },
			);
			staleChangepoints(client, slug(), view);
			return true;
		} catch {
			if (newest.get(uuid) === request) {
				set(uuid, before);
				moveBadge(next, shown);
				setRefused(uuid);
			}
			return false;
		} finally {
			setPending(pending() - 1);
		}
	};
	return {
		/** The status this page set on the changepoint, if any. */
		status: (uuid: string) => statuses().get(uuid),
		change,
		refused: (uuid: string) => refused() === uuid,
		/** The changes still out. */
		pending,
	};
};

/** How a change from one status to another moves the active count. */
export const activeDelta = (from: string, to: string) =>
	(to === "active" ? 1 : 0) - (from === "active" ? 1 : 0);

/** Move the badge's count of active changepoints, held in the shell's project. */
export const moveActive = (
	client: ReturnType<typeof useQueryClient>,
	queryKey: readonly unknown[],
	delta: number,
) => {
	if (delta !== 0) {
		client.setQueryData<JsonConsoleProject>(
			queryKey,
			(project) =>
				project && {
					...project,
					active_changepoints: Math.max(0, project.active_changepoints + delta),
				},
		);
	}
};

/**
 * Every answer that holds the project's changepoints reads again on its next
 * visit, and a list on screen of another view than `view`, the one a change
 * was made in, reads its first batch again now: it may have read before the
 * change landed. The view a change was made in keeps its rows in place.
 */
export const staleChangepoints = (
	client: ReturnType<typeof useQueryClient>,
	slug: string,
	view?: string,
) => {
	client.invalidateQueries({
		predicate: ({ queryKey: [scope, kind, project] }) =>
			scope === "console" &&
			project === slug &&
			(kind === "changepoints" || kind === "changepoint"),
		refetchType: "none",
	});
	return client.refetchQueries({
		predicate: ({
			queryKey: [scope, kind, project, search, , offset, round],
		}) =>
			scope === "console" &&
			kind === "changepoints" &&
			project === slug &&
			search !== view &&
			offset === 0 &&
			round === 0,
		type: "active",
	});
};
