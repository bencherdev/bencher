import { useLocation } from "@solidjs/router";
import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Dialog from "@bencherdev/ui/Dialog";
import Heading from "@bencherdev/ui/Heading";
import Icon from "@bencherdev/ui/Icon";
import Skeleton from "@bencherdev/ui/Skeleton";
import Table from "@bencherdev/ui/Table";
import Truncate from "@bencherdev/ui/Truncate";
import { useQueryClient } from "@tanstack/solid-query";
import {
	type Accessor,
	For,
	Match,
	Show,
	Switch,
	createEffect,
	createMemo,
	createSignal,
	on,
	onCleanup,
	onMount,
} from "solid-js";
import type {
	JsonConsoleChangepoint,
	JsonConsoleChangepointsCounts,
	JsonUpdatedChangepoints,
} from "../../types/bencher";
import { useAlertBatches } from "../alerts/batches";
import AlertsTabs from "../alerts/Tabs";
import ChangepointActions from "../changepoints/Actions";
import {
	moveActive,
	staleChangepoints,
	useChangepointChange,
} from "../changepoints/change";
import Controls from "../changepoints/Controls";
import { factsOf, modifiedOf, versionText } from "../changepoints/facts";
import {
	changepointsBatch,
	changepointsPath as changepointsApiPath,
	changepointsQuery,
} from "../changepoints/query";
import {
	type ChangepointsSearch,
	decodeSearch,
	dismissAllFilter,
	encodeSearch,
} from "../changepoints/search";
import { changepointPath } from "../changepoints/paths";
import { formatCount } from "../plot/count";
import { formatDate } from "../plot/format";
import { useProject, useProjectNavigate } from "../project";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import { type FilterNames, nameQuery } from "../reports/DimensionFilters";
import Tag from "../tag";

const SKELETON_ROWS = 8;
const COLUMNS = 5;

/** A project's changepoints, the last confirmed first, triaged in place. */
const Changepoints = () => {
	const { api, slug } = useProject();
	const location = useLocation();
	const navigate = useProjectNavigate();
	const client = useQueryClient();
	const search = createMemo(() =>
		decodeSearch(new URLSearchParams(location.search)),
	);
	const setSearch = (next: ChangepointsSearch) => {
		const query = encodeSearch(next);
		// Router paths are relative to the console's base.
		navigate(`/${slug()}/alerts/changepoints${query ? `?${query}` : ""}`, {
			scroll: false,
		});
	};
	const bootstrap = useQueryResult(() => consoleProjectQuery(api, slug()));
	const canEdit = () => bootstrap().data?.permissions.edit === true;
	const names = useNames(search);
	const changes = useChangepointChange();
	const statusOf = (row: JsonConsoleChangepoint) =>
		changes.status(row.changepoint.uuid) ?? row.changepoint.status;
	const inView = (rows: readonly JsonConsoleChangepoint[]) =>
		rows.filter((row) => statusOf(row) === search().status);

	const perPage = changepointsBatch();
	const { batches, loaded, next, first, busy, loading, nearEnd, reread } =
		useAlertBatches({
			view: () => encodeSearch(search()),
			query: (start) =>
				changepointsQuery(api, slug(), search(), { ...start, perPage }),
			size: ({ changepoints, total }) => ({
				rows: changepoints.length,
				total,
			}),
			perPage,
			inView: () => inView(rows()).length,
			keysInView: ({ changepoints }) =>
				inView(changepoints).map(({ changepoint }) => changepoint.uuid),
			inFlight: changes.pending,
		});
	/** Every loaded row once: a batch read after a change may repeat one. */
	const rows = createMemo(() => {
		const seen = new Set<string>();
		return loaded()
			.flatMap((batch) => batch.data?.changepoints ?? [])
			.filter(({ changepoint }) => {
				const fresh = !seen.has(changepoint.uuid);
				seen.add(changepoint.uuid);
				return fresh;
			});
	});
	/** The first batch's counts, moved by each change this page made that its rows were not read with. */
	const counts = createMemo(() => {
		const read = first();
		if (!read) {
			return undefined;
		}
		const moved: JsonConsoleChangepointsCounts = { ...read.counts };
		for (const row of rows()) {
			const shown = changes.status(row.changepoint.uuid);
			if (shown && shown !== row.changepoint.status) {
				moved[row.changepoint.status] -= 1;
				moved[shown] += 1;
			}
		}
		return moved;
	});
	const active = () => counts()?.active ?? 0;

	// The next batch is asked for once the rows drawn come within a screen of their end.
	const nearBottom = () => {
		const below =
			document.documentElement.scrollHeight -
			window.scrollY -
			window.innerHeight;
		if (below < window.innerHeight) {
			nearEnd();
		}
	};
	onMount(() => {
		window.addEventListener("scroll", nearBottom, { passive: true });
		window.addEventListener("resize", nearBottom, { passive: true });
		onCleanup(() => {
			window.removeEventListener("scroll", nearBottom);
			window.removeEventListener("resize", nearBottom);
		});
	});
	createEffect(
		on(
			() => loaded().length,
			() => queueMicrotask(nearBottom),
		),
	);

	/** Why Dismiss all did not go through. */
	const [refused, setRefused] = createSignal(false);
	const [confirming, setConfirming] = createSignal(false);
	const dismissAll = async () => {
		setConfirming(false);
		const read = first();
		if (!read) {
			return;
		}
		setRefused(false);
		try {
			const { data } = await api.send<JsonUpdatedChangepoints>(
				"PATCH",
				changepointsApiPath(slug()),
				{
					status: "dismissed",
					filter: dismissAllFilter(search(), read.read_time),
				},
			);
			moveActive(
				client,
				consoleProjectQuery(api, slug()).queryKey,
				-data.changed,
			);
			staleChangepoints(client, slug(), encodeSearch(search()));
			await reread();
		} catch {
			setRefused(true);
		}
	};

	return (
		<main class="page al-page">
			<div class="pagehead al-head">
				<div class="crumb-line">Alerts</div>
				<AlertsTabs
					slug={slug()}
					current="changepoints"
					limits={bootstrap().data?.active_alerts}
					changepoints={bootstrap().data?.active_changepoints}
				/>
				<div class="al-titlerow">
					<Heading level={1} size="xl" tabindex={-1}>
						<Show
							when={counts()}
							fallback={
								<>
									<Skeleton size="text" class="al-title-skel" />
									<span class="sr-only">Loading the changepoints</span>
								</>
							}
						>
							{(shown) => <>{formatCount(shown().active)} active</>}
						</Show>
					</Heading>
					{/* Drawn once the count is known, so its arrival moves nothing. */}
					<Show when={canEdit() && counts()}>
						<Button
							size="sm"
							class="al-all"
							aria-haspopup="dialog"
							disabled={active() === 0 || busy()}
							aria-label={`Dismiss all ${formatCount(active())} active changepoints that match the filters`}
							onClick={() => setConfirming(true)}
						>
							Dismiss all {formatCount(active())}
						</Button>
					</Show>
				</div>
				<p class="ph-sub al-sub">
					<Show
						when={counts()}
						fallback={<Skeleton size="text" class="al-sub-skel" />}
					>
						{(shown) => (
							<>{`${formatCount(shown().dismissed)} dismissed · ${formatCount(shown().silenced)} silenced · ${formatCount(shown().withdrawn)} withdrawn`}</>
						)}
					</Show>
				</p>
				<Show when={bootstrap().data?.permissions.edit === false}>
					<p class="ro-note">
						<Icon name="read-only" />
						Read only
					</p>
				</Show>
			</div>
			<Controls
				search={search()}
				names={names()}
				version={
					first() ? versionText(first()?.version) || "unknown" : undefined
				}
				onSearch={setSearch}
			/>
			<Show
				when={
					refused() ||
					rows().some(({ changepoint }) => changes.refused(changepoint.uuid))
				}
			>
				<Banner status="error" role="alert" class="load-error">
					<span class="grow">
						{refused()
							? "The changepoints did not change"
							: "The changepoint did not change"}
					</span>
				</Banner>
			</Show>
			<Switch>
				<Match when={first() && rows().length === 0 && !busy()}>
					<div class="card soft al-empty">
						<Heading level={2} size="lg">
							No changepoints
						</Heading>
					</div>
				</Match>
				<Match when={rows().length > 0}>
					<Table
						aria-label="Changepoints"
						aria-busy={busy() ? "true" : undefined}
					>
						<thead>
							<tr>
								<th scope="col">Line</th>
								<th scope="col" style="width:14%">
									Version
								</th>
								<th scope="col" style="width:20%">
									Change
								</th>
								<th scope="col" style="width:11%">
									Confirmed
								</th>
								<th scope="col" style="width:22%">
									Status
								</th>
							</tr>
						</thead>
						<tbody>
							<For each={rows()}>
								{(row) => (
									<Row
										slug={slug()}
										row={row}
										status={statusOf(row)}
										justNow={changes.status(row.changepoint.uuid) !== undefined}
										canEdit={canEdit()}
										onChange={(status) =>
											changes.change(
												row.changepoint.uuid,
												statusOf(row),
												status,
												encodeSearch(search()),
											)
										}
									/>
								)}
							</For>
							<Show when={loading()}>
								{/* biome-ignore lint/a11y/noAriaHiddenOnFocusable: a placeholder row has nothing to focus or read */}
								<tr aria-hidden="true">
									<td colSpan={COLUMNS}>
										<span class="ui-skeleton" data-size="text" />
									</td>
								</tr>
							</Show>
							<Show when={!loading() && next()?.isLoadingError}>
								<tr>
									<td colSpan={COLUMNS}>
										<div class="reports-failed" role="alert">
											<span>These changepoints did not load</span>
											<Button size="sm" onClick={() => next()?.refetch()}>
												Retry
											</Button>
										</div>
									</td>
								</tr>
							</Show>
						</tbody>
					</Table>
				</Match>
				<Match when={batches()[0]?.isLoadingError}>
					<Banner status="error" role="alert" class="load-error">
						<span class="grow">Changepoints did not load</span>
						<Button size="sm" onClick={() => batches()[0]?.refetch()}>
							Retry
						</Button>
					</Banner>
				</Match>
				<Match when={true}>
					<div class="lr-table al-skeleton" aria-busy="true">
						<span class="sr-only">Loading the changepoints</span>
						<For each={Array.from({ length: SKELETON_ROWS })}>
							{() => <Skeleton size="text" class="al-skeleton-row" />}
						</For>
					</div>
				</Match>
			</Switch>
			<Show when={confirming()}>
				<DismissAll
					count={active()}
					onCancel={() => setConfirming(false)}
					onConfirm={dismissAll}
				/>
			</Show>
		</main>
	);
};

export default Changepoints;

const plural = (count: number, noun: string) =>
	`${formatCount(count)} ${count === 1 ? noun : `${noun}s`}`;

/** The names of the branch, testbed, and measure the search filters by, by UUID. */
const useNames = (search: Accessor<ChangepointsSearch>) => {
	const { api, slug } = useProject();
	const branch = useQueryResult(() =>
		nameQuery(api, slug(), "branches", search().branch),
	);
	const testbed = useQueryResult(() =>
		nameQuery(api, slug(), "testbeds", search().testbed),
	);
	const measure = useQueryResult(() =>
		nameQuery(api, slug(), "measures", search().measure),
	);
	return (): FilterNames => ({
		branch: branch().data,
		testbed: testbed().data,
		measure: measure().data,
	});
};

/** A changepoint's row: its line, its version, its change, when it was confirmed, and its status. */
const Row = (props: {
	slug: string;
	row: JsonConsoleChangepoint;
	status: string;
	justNow: boolean;
	canEdit: boolean;
	onChange: (status: "active" | "dismissed") => void;
}) => {
	const facts = createMemo(() => factsOf(props.row.changepoint));
	return (
		<tr classList={{ "lr-dim": props.status !== "active" }}>
			<td>
				<a
					class="ui-parts"
					href={changepointPath(props.slug, props.row.changepoint.uuid)}
					aria-label={`${facts().name}, open the changepoint`}
				>
					<Truncate text={facts().benchmark} tail />
					<For each={facts().tags}>
						{(tag) => (
							<>
								{" "}
								<Tag tag={tag} />
							</>
						)}
					</For>
					<Show when={facts().metric}>
						{(metric) => (
							<>
								{" "}
								<span class="lr-tag">{metric()}</span>
							</>
						)}
					</Show>
				</a>
				<div class="th-quiet">
					{facts().measure} · {facts().branch} · {facts().testbed}
				</div>
			</td>
			<td class="th-mono">{facts().version}</td>
			<td class="lr-num">
				<span
					classList={{
						"lr-worse": facts().change.tone === "worse",
						"lr-better": facts().change.tone === "better",
					}}
				>
					{facts().change.text}
				</span>
				<div class="th-quiet">
					{facts().before} → {facts().after}
				</div>
			</td>
			<td>{formatDate(props.row.confirmed)}</td>
			<td class="lr-act">
				<ChangepointActions
					name={facts().name}
					status={props.status}
					justNow={props.justNow}
					modified={modifiedOf(props.row.changepoint)}
					onDismiss={
						props.canEdit ? () => props.onChange("dismissed") : undefined
					}
					onRestore={props.canEdit ? () => props.onChange("active") : undefined}
				/>
			</td>
		</tr>
	);
};

const DismissAll = (props: {
	count: number;
	onCancel: () => void;
	onConfirm: () => void;
}) => (
	<Dialog aria-labelledby="cp-da-title" onDismiss={props.onCancel}>
		<div class="ui-dialog-head">
			<h2 id="cp-da-title">
				Dismiss {plural(props.count, "active changepoint")}?
			</h2>
			<Button
				variant="ghost"
				iconOnly
				aria-label="Close"
				onClick={props.onCancel}
			>
				<Icon name="close" />
			</Button>
		</div>
		<div class="ui-dialog-foot">
			<Button onClick={props.onCancel}>Cancel</Button>
			<Button variant="primary" onClick={props.onConfirm}>
				Dismiss {plural(props.count, "changepoint")}
			</Button>
		</div>
	</Dialog>
);
