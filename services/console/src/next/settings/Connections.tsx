import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Skeleton from "@bencherdev/ui/Skeleton";
import { type QueryClient, useQueryClient } from "@tanstack/solid-query";
import {
	Match,
	Show,
	Switch,
	createEffect,
	createMemo,
	createSignal,
	onCleanup,
} from "solid-js";
// Types alone: an enum's object would join the types every console page loads.
import type {
	JsonGitHubRepositories,
	JsonProjectCi,
	JsonProjectGitHub,
} from "../../types/bencher";
import { type Api, ApiError } from "../api";
// Through Settings' chunk, which keeps the modules both share in one file.
import { apiMessage } from "../pages/Settings";
import { useProject } from "../project";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import { type Plain, projectPath, stepsQuery } from "../setup/query";
import type { Reads } from "./connections";
import type GitHubCard from "./GitHubCard";
import Head from "./Head";

/** What the project is connected to: GitHub first, with later integrations beside it. */
const Connections = () => {
	const { api, slug } = useProject();
	const bootstrap = useQueryResult(() => consoleProjectQuery(api, slug()));
	// The API reads and changes a connection only for a reader with manage.
	const manage = () => bootstrap().data?.permissions.manage;
	return (
		<>
			<Head slug={slug()} title="Connections" readOnly={manage() === false} />
			{/* A press can end once the reader has gone to another project. */}
			<Show when={slug()} keyed>
				{(slug) => <GitHub api={api} slug={slug} manage={manage()} />}
			</Show>
		</>
	);
};

export default Connections;

const queriesOf = (api: Api, slug: string) =>
	[githubQuery(api, slug), ciQuery(api, slug), stepsQuery(api, slug)] as const;

/**
 * The reads start beside the shell's request, not a round after it. A
 * refusal, such as a server with no app, is the card's answer until the
 * reader retries, rather than a second round.
 */
export const prefetch = (client: QueryClient, api: Api, slug: string) =>
	Promise.all(
		queriesOf(api, slug).map(async ({ queryKey, queryFn, meta }) => {
			if (client.getQueryState(queryKey)?.status !== "error") {
				await client.prefetchQuery<unknown>({
					queryKey,
					queryFn,
					meta,
					staleTime: VISIT,
				});
			}
		}),
	);

/**
 * How old a read may be when the reader comes to the card. The setup page, the
 * steps above the runs, and GitHub change what it shows, so it takes what it
 * read for this visit alone.
 */
const VISIT = 5_000;

/** Read all again: GitHub, or a press, can have changed each of them. */
const reread = (client: QueryClient, api: Api, slug: string) =>
	Promise.all(
		queriesOf(api, slug).map(({ queryKey }) =>
			client.invalidateQueries({ queryKey }),
		),
	);

const GitHub = (props: {
	api: Api;
	slug: string;
	manage: boolean | undefined;
}) => {
	const { api, slug } = props;
	const client = useQueryClient();
	/** Each once, on its own. */
	const once = () => ({
		enabled: props.manage !== false,
		retryOnMount: false,
		refetchInterval: false as const,
	});
	const [githubOf, ciOf, stepsOf] = queriesOf(api, slug);
	const github = useQueryResult(() => ({ ...githubOf, ...once() }));
	const ci = useQueryResult(() => ({ ...ciOf, ...once() }));
	const steps = useQueryResult(() => ({ ...stepsOf, ...once() }));
	/** Whether each has answered, or failed. A Retry then leaves the rows as they are. */
	const isRead = createMemo(
		(was: boolean) =>
			was ||
			[github(), ci(), steps()].every(
				({ data, isError }) => data !== undefined || isError,
			),
		false,
	);
	/** Why this server has no GitHub at all, as the API says it. */
	const refused = () => {
		const { error } = github();
		return error instanceof ApiError &&
			error.kind === "not_found" &&
			!hasNoApp(error)
			? error
			: undefined;
	};
	// A press reads all again, and a refused read has no error until it is refused again.
	const isAppless = createMemo(
		(was: boolean) => was || hasNoApp(github().error),
		false,
	);
	const reads = (): Reads => ({
		github: newest(github()) ?? (isAppless() ? "no_app" : undefined),
		ci: newest(ci()),
		steps: newest(steps()),
	});

	const listed = () => {
		const repositories = returned();
		return repositories?.project === slug
			? repositories.repositories
			: undefined;
	};
	createEffect(() => {
		if (listed()) {
			const later = setTimeout(
				() => void reread(client, api, slug),
				recheck.after,
			);
			onCleanup(() => clearTimeout(later));
		}
	});

	// The card's code comes after the answers, so it is no part of what the page needs to draw.
	const [Card, setCard] = createSignal<typeof GitHubCard>();
	const [isMissed, setMissed] = createSignal(false);
	const load = () => {
		setMissed(false);
		import("./GitHubCard").then(
			({ default: view }) => setCard(() => view),
			() => setMissed(true),
		);
	};
	createEffect(() => {
		if (isRead() && props.manage === true && !refused() && !Card()) {
			load();
		}
	});

	let heading: HTMLHeadingElement | undefined;
	return (
		<section class="setcard" aria-labelledby="sec-github">
			<div class="setcard-head">
				<h2
					class="seclabel"
					id="sec-github"
					tabindex="-1"
					ref={(element) => {
						heading = element;
					}}
				>
					GitHub
				</h2>
			</div>
			<Show when={props.manage !== false}>
				<Switch fallback={<Skeleton size="card" />}>
					<Match when={refused()}>
						{(refused) => (
							<div class="setcard-body">
								<p class="text2">{apiMessage(refused())}</p>
							</div>
						)}
					</Match>
					<Match when={isMissed()}>
						<div class="setcard-body">
							<Banner status="error" role="alert" class="load-error">
								<span class="grow">GitHub did not load</span>
								<Button size="sm" onClick={load}>
									Retry
								</Button>
							</Banner>
						</div>
					</Match>
					<Match when={isRead() && Card()} keyed>
						{(Card) => (
							<Card
								api={api}
								slug={slug}
								reads={reads()}
								listed={listed()}
								retry={{
									github: () => github().refetch(),
									ci: () => ci().refetch(),
									steps: () => steps().refetch(),
								}}
								reread={() => reread(client, api, slug)}
								onLost={() => heading?.focus()}
							/>
						)}
					</Match>
				</Switch>
			</Show>
		</section>
	);
};

export const githubQuery = (api: Api, slug: string) => ({
	queryKey: ["console", "github", slug],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(
			await api.get<Plain<JsonProjectGitHub>>(
				`${projectPath(slug)}/github`,
				signal,
			)
		).data,
	meta: UNSTORED,
});

const ciQuery = (api: Api, slug: string) => ({
	queryKey: ["console", "ci", slug],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(await api.get<Plain<JsonProjectCi>>(`${projectPath(slug)}/ci`, signal))
			.data,
	meta: UNSTORED,
});

/**
 * The cache stores neither the link nor the CI access, as it stores no steps.
 * An old one from before a reload would else show beside new steps.
 */
const UNSTORED = { unfinished: () => true };

/**
 * An answer, unless a newer read failed: nobody knows what holds since. One
 * that is no object is not the API's, and says as little.
 */
const newest = <Data,>({
	data,
	isError,
}: {
	data: Data | undefined;
	isError: boolean;
}) => (!isError && data instanceof Object ? data : undefined);

/** Whether the server has no GitHub App, which says nothing of the CI access. */
const hasNoApp = (error: Error | null) => {
	try {
		return (
			JSON.parse(error?.message ?? "").error_code === "github_not_configured"
		);
	} catch {
		return false;
	}
};

// A GitHub return's grants live in memory alone, never in the cache that
// persists, so a reload drops them.
const [returned, setReturned] = createSignal<JsonGitHubRepositories>();

/** Keep the repositories a GitHub return listed, for its project's card, or forget them. */
export const hold = (repositories: JsonGitHubRepositories | undefined) =>
	setReturned(repositories);

/** Where the reader leaves for GitHub. */
export const away = { to: (url: string) => location.assign(url) };

/** How long after a return the card reads once more: GitHub may tell the API about an installation seconds after it sends the reader back. */
export const recheck = { after: 16_000 };
