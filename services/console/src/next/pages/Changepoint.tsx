import { useLocation, useParams } from "@solidjs/router";
import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Heading from "@bencherdev/ui/Heading";
import Icon from "@bencherdev/ui/Icon";
import Skeleton from "@bencherdev/ui/Skeleton";
import Truncate from "@bencherdev/ui/Truncate";
import {
	For,
	type JSX,
	Match,
	Show,
	Suspense,
	Switch,
	createComputed,
	createMemo,
	createSignal,
	lazy,
	on,
	onCleanup,
	onMount,
} from "solid-js";
import type {
	JsonConsoleChangepoint,
	JsonConsoleChangepointDetail,
} from "../../types/bencher";
import { ApiError } from "../api";
import { SILENCED } from "../changepoints/Actions";
import { useChangepointChange } from "../changepoints/change";
import {
	type ChangepointFacts,
	factsOf,
	modifiedOf,
	versionText,
} from "../changepoints/facts";
import { changepointQuery } from "../changepoints/query";
import Dot from "../dot";
import { plotData } from "../explore/data";
import { type GitHubLinks, consoleGitHub } from "../github";
import { leafOf } from "../leaf";
import { changepointLinks } from "../changepoints/links";
import { changepointPath, changepointsPath } from "../changepoints/paths";
import { pointsSearch, readPoints } from "../changepoints/points";
import { projectPath, reportPath } from "../paths";
import Plot from "../plot/Plot";
import PointsControl from "../plot/PointsControl";
import type { PlotPoints } from "../plot/types";
import { formatDate } from "../plot/format";
import {
	INPUTS,
	PROFILE_ID,
	type ProfileView,
	parseProfileView,
	profileViewSearch,
} from "../profile/view";
import { useEntityTitle, useProject, useProjectNavigate } from "../project";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import Tag from "../tag";
import { modelText } from "../thresholds/text";

/** Only a changepoint with a profile draws one. */
const StepProfile = lazy(() => import("../changepoints/StepProfile"));

const NOTE = "4w either side of its version";

// A UUID, hyphenated or simple, as the API parses one; it refuses anything else before looking.
const UUID =
	/^(?:[0-9a-f]{32}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i;

/** One changepoint: its line, its status and action, its plot, its facts, and its history. */
const Changepoint = () => {
	const { api, slug } = useProject();
	const params = useParams<{ changepoint: string }>();
	const location = useLocation();
	const navigate = useProjectNavigate();
	// The page opens in the median view, the line its changepoint was found on.
	const points = createMemo(() => readPoints(location.search));
	const profileView = createMemo(() =>
		parseProfileView(new URLSearchParams(location.search)),
	);
	const show = (points: PlotPoints, profile: ProfileView, replace = false) => {
		const search = [pointsSearch(points).slice(1), profileViewSearch(profile)]
			.filter(Boolean)
			.join("&");
		// Router paths are relative to the console's base.
		navigate(
			`/${slug()}/alerts/changepoints/${params.changepoint}${search && `?${search}`}`,
			{ scroll: false, replace },
		);
	};
	/** Whether the reader has used the changepoint's page, which then no longer moves by itself. */
	let isUsed = false;
	createComputed(
		on(
			() => params.changepoint,
			() => {
				isUsed = false;
			},
		),
	);
	onMount(() => {
		const onInput = () => {
			isUsed = true;
		};
		for (const type of INPUTS) {
			window.addEventListener(type, onInput, { passive: true });
		}
		onCleanup(() => {
			for (const type of INPUTS) {
				window.removeEventListener(type, onInput);
			}
		});
	});
	/** Goes to the profile where the URL names it, or how it is drawn, as a zoom leaves no fragment. */
	const openProfile = (section: HTMLElement) => {
		if (
			location.hash === `#${PROFILE_ID}` ||
			profileViewSearch(profileView())
		) {
			// On Back the browser first scrolls to where the page was left.
			requestAnimationFrame(() => {
				if (!isUsed) {
					// During a smooth scroll the browser drops a turn of the wheel, and can undo any other scroll.
					section.scrollIntoView({ behavior: "instant" });
				}
			});
		}
	};
	const bootstrap = useQueryResult(() => consoleProjectQuery(api, slug()));
	const github = consoleGitHub(() => bootstrap().data);
	const valid = () => UUID.test(params.changepoint);
	const query = useQueryResult(() => ({
		...changepointQuery(api, slug(), params.changepoint),
		enabled: valid(),
	}));
	const detail = () => query().data;
	const facts = createMemo(() => {
		const current = detail();
		return current && factsOf(current.changepoint.changepoint);
	});
	useEntityTitle("Changepoint", () => {
		const benchmark = facts()?.benchmark;
		return benchmark && leafOf(benchmark);
	});
	const changes = useChangepointChange();
	// The plot keeps its drawing while only the changepoint's own facts change.
	const perf = createMemo(() => detail()?.perf);
	const drawn = createMemo(() => {
		const current = perf();
		return current && plotData(current);
	});

	const failure = () => {
		const { data, error } = query();
		return data || !error
			? undefined
			: error instanceof ApiError
				? error.kind
				: "network";
	};
	const missing = () => !valid() || failure() === "not_found";
	const readOnly = () => bootstrap().data?.permissions.edit === false;

	return (
		<Show when={!missing()} fallback={<NotFound slug={slug()} />}>
			<Switch>
				<Match
					when={bootstrap().data && detail() && facts() ? detail() : undefined}
				>
					{(current) => {
						const uuid = () => current().changepoint.changepoint.uuid;
						const status = () =>
							changes.status(uuid()) ??
							current().changepoint.changepoint.status;
						return (
							<Page
								slug={slug()}
								detail={current()}
								facts={facts() as ChangepointFacts}
								status={status()}
								justNow={changes.status(uuid()) !== undefined}
								readOnly={readOnly()}
								refused={changes.refused(uuid())}
								onChange={(next) => changes.change(uuid(), status(), next)}
								plot={drawn()}
								points={points()}
								onPoints={(next) => show(next, profileView())}
								profileView={profileView()}
								onProfileView={(next, replace) => show(points(), next, replace)}
								profileRef={openProfile}
								github={github}
							/>
						);
					}}
				</Match>
				<Match when={failure()}>
					<main class="page">
						<div class="pagehead">
							<div class="ph-title">
								<Crumb slug={slug()} />
								<Heading level={1} size="xl">
									Changepoint
								</Heading>
							</div>
						</div>
						<Banner status="error" role="alert" class="load-error">
							<span class="grow">This changepoint did not load</span>
							<Button size="sm" onClick={() => query().refetch()}>
								Retry
							</Button>
						</Banner>
					</main>
				</Match>
				<Match when={true}>
					<Loading slug={slug()} />
				</Match>
			</Switch>
		</Show>
	);
};

export default Changepoint;

const Page = (props: {
	slug: string;
	detail: JsonConsoleChangepointDetail;
	facts: ChangepointFacts;
	status: string;
	/** Changed on this page, while the reader stays. */
	justNow: boolean;
	readOnly: boolean;
	refused: boolean;
	onChange: (status: "active" | "dismissed") => void;
	plot: ReturnType<typeof plotData> | undefined;
	points: PlotPoints;
	onPoints: (points: PlotPoints) => void;
	profileView: ProfileView;
	onProfileView: (view: ProfileView, replace?: boolean) => void;
	profileRef: (section: HTMLElement) => void;
	github: GitHubLinks;
}) => {
	const [hidden, setHidden] = createSignal<string[]>([]);
	const [focused, setFocused] = createSignal<string | null>();
	const changepoint = () => props.detail.changepoint.changepoint;
	const modified = () => modifiedOf(changepoint());
	const action = () =>
		props.readOnly ||
		(props.status !== "active" && props.status !== "dismissed")
			? undefined
			: props.status === "active"
				? "Dismiss"
				: "Restore";
	return (
		<main class="page">
			<div class="pagehead rp-head">
				<div class="ph-title">
					<Crumb slug={props.slug} readOnly={props.readOnly} />
					<div class="ap-titlerow">
						<Heading level={1} size="xl">
							<Truncate text={props.facts.benchmark} tail reveal />
							<For each={props.facts.tags}>
								{(tag) => (
									<>
										{" "}
										<Tag tag={tag} reveal class="ap-tag" />
									</>
								)}
							</For>
							<Show when={props.facts.metric}>
								{(metric) => (
									<>
										{" "}
										<span class="lr-tag ap-tag">
											<Truncate text={metric()} reveal />
										</span>
									</>
								)}
							</Show>
						</Heading>
						<span
							class="rp-alerts"
							classList={{ off: props.status !== "active" }}
						>
							<svg class="lr-alertdot" viewBox="0 0 8 8" aria-hidden="true">
								<circle cx="4" cy="4" r="4" />
							</svg>
							<Switch>
								<Match when={props.status === "active"}>Active</Match>
								<Match when={props.status === "silenced"}>{SILENCED}</Match>
								<Match when={props.status === "withdrawn"}>
									Withdrawn <When ms={modified()} />
								</Match>
								<Match when={props.justNow}>Dismissed just now</Match>
								<Match when={true}>
									Dismissed <When ms={modified()} />
								</Match>
							</Switch>
						</span>
					</div>
				</div>
				<Show when={action()}>
					{(label) => (
						<div class="ph-actions rp-actions">
							<Button
								variant="primary"
								size="sm"
								class="ap-act"
								aria-label={`${label()} the changepoint on ${props.facts.name}`}
								onClick={() =>
									props.onChange(
										props.status === "active" ? "dismissed" : "active",
									)
								}
							>
								{label()}
							</Button>
						</div>
					)}
				</Show>
				<p class="ph-sub">
					<span class="ui-parts">
						<Truncate text={props.facts.measure} tail reveal />
						<Dot />
						<Truncate text={props.facts.branch} tail reveal />
						<Dot />
						<Truncate text={props.facts.testbed} tail reveal />
					</span>
				</p>
			</div>
			<Show when={props.refused}>
				<Banner status="error" role="alert" class="load-error">
					<span class="grow">The changepoint did not change</span>
				</Banner>
			</Show>
			<div class="ex-ctl">
				<PointsControl value={props.points} onChange={props.onPoints} />
			</div>
			<Plot
				data={props.plot}
				hidden={hidden()}
				focused={focused()}
				onHiddenChange={setHidden}
				onFocusChange={setFocused}
				note={NOTE}
				label={`${props.facts.name}, 4 weeks either side of its version`}
				reportHref={(uuid) => reportPath(props.slug, uuid)}
				github={props.github}
				points={props.points}
				changepoints={{
					...changepointLinks(() => props.slug, changepoint().uuid),
					status: (uuid) =>
						uuid === changepoint().uuid &&
						(props.status === "active" || props.status === "dismissed")
							? props.status
							: undefined,
				}}
			/>
			<section class="ap-facts" aria-label="The changepoint">
				<dl>
					<Fact term="Version">{props.facts.version}</Fact>
					<Fact term="Before" number>
						{props.facts.before}
					</Fact>
					<Fact term="After" number>
						{props.facts.after}
					</Fact>
					<div class="ap-fact">
						<dt class="eyebrow">Change</dt>
						<dd
							class="lr-num"
							classList={{
								"lr-worse": props.facts.change.tone === "worse",
								"lr-better": props.facts.change.tone === "better",
							}}
						>
							<Show when={props.facts.change.arrow}>
								<span aria-hidden="true">{props.facts.change.arrow} </span>
							</Show>
							{props.facts.change.text}
							<Show when={props.facts.change.tone}>
								{" "}
								{props.facts.change.tone}
							</Show>
						</dd>
					</div>
					<Fact term="p value" number>
						{props.facts.pvalue}
					</Fact>
					<Show when={props.facts.model}>
						{(model) => (
							<Fact term="Model">
								<a
									class="th-mono"
									href={`${projectPath(props.slug, "thresholds")}/${props.facts.threshold}`}
									aria-label={`${modelText(model())}, open the threshold`}
								>
									{modelText(model())}
								</a>
							</Fact>
						)}
					</Show>
				</dl>
			</section>
			{/* Another section for each changepoint, which opens where its own URL says. */}
			<Show when={changepoint().profile && changepoint().uuid} keyed>
				<Suspense>
					<Show when={changepoint().profile}>
						{(profile) => (
							<StepProfile
								ref={props.profileRef}
								profile={profile()}
								zoom={props.profileView.frame}
								onZoomChange={(frame) =>
									props.onProfileView({ ...props.profileView, frame })
								}
								view={props.profileView.share ? "share" : "time"}
								onViewChange={(by) =>
									props.onProfileView(
										{ ...props.profileView, share: by === "share" },
										true,
									)
								}
							/>
						)}
					</Show>
				</Suspense>
			</Show>
			<section class="ap-facts" aria-label="History">
				<Heading level={2} size="md">
					History
				</Heading>
				{/* The whole width of the section, under its heading. */}
				<ul
					style={{
						"flex-basis": "100%",
						display: "grid",
						gap: "4px",
						margin: "0",
						padding: "0",
						"list-style": "none",
					}}
				>
					<Show when={props.detail.superseded_by}>
						{(successor) => (
							<Move
								slug={props.slug}
								label="Moved to"
								row={successor()}
								at={successor().confirmed}
							/>
						)}
					</Show>
					<Switch>
						<Match when={props.status === "dismissed" && props.justNow}>
							<li>Dismissed just now</li>
						</Match>
						<Match when={props.status === "active" && props.justNow}>
							<li>Restored just now</li>
						</Match>
						<Match when={props.status === "dismissed"}>
							<li>
								Dismissed <When ms={modified()} />
							</li>
						</Match>
						<Match when={props.status === "silenced"}>
							<li>
								Silenced <When ms={modified()} />
							</li>
						</Match>
						<Match when={props.status === "withdrawn"}>
							<li>
								Withdrawn <When ms={modified()} />
							</li>
						</Match>
						<Match when={modified() > props.detail.changepoint.confirmed}>
							<li>
								Restored <When ms={modified()} />
							</li>
						</Match>
					</Switch>
					<li>
						Confirmed <When ms={props.detail.changepoint.confirmed} />
					</li>
					<li>
						Found <When ms={Date.parse(changepoint().created)} />
					</li>
					<For each={props.detail.supersedes}>
						{(older) => (
							<Move
								slug={props.slug}
								label="Moved from"
								row={older}
								at={modifiedOf(older.changepoint)}
							/>
						)}
					</For>
				</ul>
			</section>
		</main>
	);
};

/** A step this changepoint moved from or to: its version, linked to its page, and when it moved. */
const Move = (props: {
	slug: string;
	label: string;
	row: JsonConsoleChangepoint;
	at: number;
}) => (
	<li>
		{props.label}{" "}
		<a
			href={changepointPath(props.slug, props.row.changepoint.uuid)}
			style={{ "text-decoration": "underline" }}
		>
			{versionText(props.row.changepoint.threshold.branch.head.version)}
		</a>{" "}
		<When ms={props.at} />
	</li>
);

const When = (props: { ms: number }) => (
	<time datetime={new Date(props.ms).toISOString()}>
		{formatDate(props.ms)}
	</time>
);

const Fact = (props: {
	term: string;
	number?: boolean;
	children: JSX.Element;
}) => (
	<div class="ap-fact">
		<dt class="eyebrow">{props.term}</dt>
		<dd classList={{ "lr-num": props.number === true }}>{props.children}</dd>
	</div>
);

/** The way back to Changepoints, and whether the reader can only read, where its arrival takes no width from the title. */
const Crumb = (props: { slug: string; readOnly?: boolean }) => (
	<div class="crumb-line">
		<a href={projectPath(props.slug, "alerts")}>Alerts</a>
		<span aria-hidden="true">/</span>
		<a href={changepointsPath(props.slug)}>Changepoints</a>
		<span aria-hidden="true">/</span>
		<Show when={props.readOnly}>
			<span class="rp-ro">
				<Icon name="read-only" />
				Read only
			</span>
		</Show>
	</div>
);

/** The page's frame before the changepoint and the reader's permissions arrive; the page replaces it whole, so nothing in it moves. */
const Loading = (props: { slug: string }) => (
	<main class="page" aria-busy="true">
		<div class="pagehead rp-head">
			<div class="ph-title">
				<Crumb slug={props.slug} />
				<div class="ap-titlerow">
					<Skeleton size="text" class="ap-title-skel" />
					<span class="sr-only">Loading the changepoint</span>
				</div>
			</div>
			<p class="ph-sub">
				<Skeleton size="text" class="al-sub-skel" />
			</p>
		</div>
		<Skeleton size="card" class="ap-plot-skel" />
		<Skeleton size="card" class="ap-facts-skel" />
	</main>
);

const NotFound = (props: { slug: string }) => (
	<main class="page">
		<div class="pagehead">
			<div class="ph-title">
				<Crumb slug={props.slug} />
				<Heading level={1} size="xl">
					Changepoint not found
				</Heading>
			</div>
		</div>
	</main>
);
