import { Match, Show, Switch, createEffect, createSignal } from "solid-js";
import ContentSkeleton from "../ContentSkeleton";
import { useEntityTitle, useProject, useProjectNavigate } from "../project";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import type { batchQuery } from "../runs/query";
import After from "./After";
import FirstRun from "./FirstRun";
import Page, { ReadOnly, Wait } from "./Page";
import { serverOf } from "./prompt";
import { useSteps } from "./query";
import Start, { BEFORE } from "./Start";
import Steps from "./Steps";
import type { Way } from "./Tabs";
import Unread from "./Unread";

/** The setup of a project, at its own address or at the root of a project with no runs. */
const ProjectSetup = (props: {
	/** The root's list of runs, which takes over once it has one. */
	poll?: (() => ReturnType<typeof batchQuery>) | undefined;
	/** Hears whether the page shows a key that nothing else has. */
	onHold?: ((holds: boolean) => void) | undefined;
}) => {
	const { api, slug, host } = useProject();
	const navigate = useProjectNavigate();
	const bootstrap = useQueryResult(() => consoleProjectQuery(api, slug()));
	const project = () => bootstrap().data;
	const manage = () => project()?.permissions.manage === true;
	/** A reader of a public project with no role in it, whom the API tells nothing of a setup. */
	const isStranger = () => project()?.member === false && !manage();
	// A server without Bencher Plus sends nothing here, and has no setup from a repository.
	const hasSetups = () => project()?.setup_open !== undefined;
	const { steps, poll: pace } = useSteps(api, slug, () => ({
		enabled: hasSetups() && !isStranger(),
	}));
	const { poll } = props;
	if (poll) {
		useQueryResult(() => ({ ...poll(), refetchInterval: pace() }));
	}
	const [way, setWay] = createSignal<Way>("agent");
	const [harness, setHarness] = createSignal<string>();
	const server = serverOf(host);
	useEntityTitle("Runs", () =>
		project() && !isStranger() ? "Set up Bencher" : undefined,
	);
	createEffect(() => {
		// The root says what a stranger may see: the runs, or that there are none.
		if (isStranger() && !poll) {
			navigate(`/${slug()}`, { replace: true });
		}
	});
	const setup = () => steps().data?.setup;
	/** Whether the steps on the page are older than the poll says: its newest read failed, or waits for a network. */
	const isBehind = () => steps().isError || steps().isPaused;

	return (
		<Switch fallback={<ContentSkeleton />}>
			<Match when={isStranger()}>
				<Show when={poll} fallback={<ContentSkeleton />}>
					<Page name={project()?.project.name} title="No reports yet">
						<ReadOnly />
					</Page>
				</Show>
			</Match>
			<Match when={!hasSetups() && project()}>
				{(project) => (
					<Page name={project().project.name}>
						<Show when={!manage()}>
							<ReadOnly />
						</Show>
						<FirstRun
							version={project().project.bmf_version}
							server={server}
							manage={manage()}
						/>
						<Show when={poll}>
							<Wait mark="now" text="Waiting for the first report" />
						</Show>
					</Page>
				)}
			</Match>
			<Match when={setup() && project()}>
				{(project) => (
					<Show when={setup()}>
						{(setup) => (
							<After
								setup={setup()}
								at={steps().dataUpdatedAt}
								unread={isBehind() ? () => void steps().refetch() : undefined}
								project={project()}
								server={server}
								way={way()}
								onWay={setWay}
								harness={harness()}
								onHarness={setHarness}
								onHold={props.onHold}
							/>
						)}
					</Show>
				)}
			</Match>
			<Match when={steps().data && project()}>
				{(project) => (
					<Page name={project().project.name} steps={<Steps rows={BEFORE} />}>
						<Show when={manage()} fallback={<ReadOnly />}>
							<Start
								server={server}
								project={project().project.slug}
								way={way()}
								onWay={setWay}
								// A version 0 project refuses the thresholds that a setup starts with.
								hand={
									project().project.bmf_version === 0 ? (
										<FirstRun version={0} server={server} manage />
									) : undefined
								}
							/>
						</Show>
					</Page>
				)}
			</Match>
			<Match when={steps().error}>
				<main class="page">
					<Unread onRetry={() => void steps().refetch()} />
				</main>
			</Match>
		</Switch>
	);
};

export default ProjectSetup;
