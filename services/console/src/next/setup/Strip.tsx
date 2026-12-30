import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Icon from "@bencherdev/ui/Icon";
import Skeleton from "@bencherdev/ui/Skeleton";
import { useQueryClient } from "@tanstack/solid-query";
import {
	Index,
	Match,
	Show,
	Switch,
	createEffect,
	createSignal,
	onCleanup,
} from "solid-js";
import type { JsonConsoleProject } from "../../types/bencher";
import { ORGANIZATIONS_PATH } from "../paths";
import { useProject } from "../project";
import { consoleProjectQuery } from "../queries";
import { useQueryResult } from "../query";
import { createServerClock } from "./clock";
import { failureOf } from "./failure";
import { ReadOnly } from "./Page";
import { closeSetup, leaveForGitHub } from "./presses";
import { type SetupSteps, mayInviteQuery, useSteps } from "./query";
import { type Press, needsPush, setupPagePath } from "./steps";
import { StepAction, StepMark, Tag } from "./Steps";
import css from "./strip.css?inline";
import { type Cell, stripOf } from "./cells";
import { adopt, adoptStyles } from "./styles";
import Unread from "./Unread";

interface Props {
	/** None once the row is about to go. */
	project: JsonConsoleProject | undefined;
	/** The projects whose row this document has shown, which have it until it loads again or the steps are closed. */
	shown: Set<string>;
}

/** The steps of a project's setup above its runs, in 1 row that opens the setup page. */
const Strip = (props: Props) => {
	adoptStyles();
	adopt(css);
	const { slug } = useProject();
	return (
		// Runs keeps this row from one project to the next, and nothing of the last one may stay.
		<Show when={slug()} keyed>
			{(slug) => <Steps slug={slug} {...props} />}
		</Show>
	);
};

export default Strip;

const Steps = (props: Props & { slug: string }) => {
	const { api } = useProject();
	// A press can end once the reader has gone to another project.
	const { slug } = props;
	props.shown.add(slug);
	let isLeft = false;
	onCleanup(() => {
		isLeft = true;
	});
	const client = useQueryClient();
	const { steps } = useSteps(
		api,
		() => slug,
		() => ({ refetchOnMount: "always" }),
	);
	/** The setup, unless its steps are closed. */
	const setup = () => {
		const setup = steps().data?.setup;
		return setup?.closed ? undefined : setup;
	};
	const manage = () => props.project?.permissions.manage === true;
	createEffect((listed: string[] | undefined) => {
		const reports = setup()?.steps.flatMap(reportOf) ?? listed;
		// The list below has read the first ones too.
		if (listed && reports?.some((report) => !listed.includes(report))) {
			void client.invalidateQueries({
				// Every search of the project's runs, whose key ends in its batch (`batchKey`).
				queryKey: ["console", "runs", slug],
				predicate: ({ queryKey }) => queryKey.at(-1) === 1,
			});
		}
		return reports;
	});
	createEffect(() => {
		const { data, isFetchedAfterMount } = steps();
		// The project says that a setup is open, so a close that the cache has is over.
		if (data && isFetchedAfterMount && !setup()) {
			props.shown.delete(slug);
			// The project says so too from here on, until a read says that they are open again.
			client.setQueryData<JsonConsoleProject>(
				consoleProjectQuery(api, slug).queryKey,
				(project) => project && { ...project, setup_open: false },
			);
		}
	});

	let row: HTMLElement | undefined;
	/** A press turns its button off, and an answer can take it away, so the focus goes back to it, or to what took its place. */
	const keepFocus = (from: Element | null) => {
		if (document.activeElement === document.body) {
			const place = from?.isConnected
				? from
				: (row?.querySelector(".su-strip-act .ui-button") ??
					row?.querySelector("a, button"));
			(place as HTMLElement | null | undefined)?.focus();
		}
	};
	const retry = async () => {
		const from = document.activeElement;
		await steps().refetch();
		keepFocus(from);
	};

	const [busy, setBusy] = createSignal(false);
	const [failure, setFailure] = createSignal("");
	/** Do `work`, or say that it `failed`, and read the steps again: a refusal can have changed them too. */
	const press = async (failed: string, work: () => Promise<unknown>) => {
		const from = document.activeElement;
		setBusy(true);
		setFailure("");
		try {
			await work();
		} catch (error) {
			setFailure(failureOf(error, failed));
		}
		await steps().refetch();
		setBusy(false);
		keepFocus(from);
	};
	const pressOf = (step: Press) => {
		switch (step) {
			case "install":
			case "authorize":
				return press("Bencher did not start the link", () =>
					leaveForGitHub(api, slug, step, () => isLeft),
				);
			// The setup page has these.
			case "key":
			case "revoke":
			case "grant":
				return undefined;
		}
	};
	const close = async () => {
		await press("Bencher did not close the setup", () =>
			closeSetup(api, slug, true),
		);
		// The button goes with the row.
		if (document.activeElement === document.body) {
			const heading = document.querySelector<HTMLElement>("main h1");
			heading?.setAttribute("tabindex", "-1");
			heading?.focus();
		}
	};

	return (
		<>
			<section
				class="setcard su-strip"
				aria-label="Setup"
				ref={(element) => {
					row = element;
				}}
			>
				<Switch fallback={<Skeleton size="card" />}>
					<Match when={setup() && props.project}>
						{(project) => (
							<Show when={setup()}>
								{(setup) => (
									<Row
										setup={setup()}
										at={steps().dataUpdatedAt}
										onRetry={
											steps().isError || steps().isPaused
												? () => void retry()
												: undefined
										}
										project={project()}
										slug={slug}
										busy={busy()}
										onPress={(step) => void pressOf(step)}
									/>
								)}
							</Show>
						)}
					</Match>
					<Match when={steps().error}>
						<Unread onRetry={() => void retry()} />
					</Match>
				</Switch>
				<Show when={manage() && setup()}>
					<Button
						variant="ghost"
						iconOnly
						disabled={busy()}
						aria-label="Close the setup steps"
						onClick={() => void close()}
					>
						<Icon name="close" />
					</Button>
				</Show>
			</section>
			<Show when={failure()}>
				<Banner status="error" role="alert">
					{failure()}
				</Banner>
			</Show>
		</>
	);
};

const Row = (props: {
	setup: SetupSteps;
	/** When the browser got the answer. */
	at: number;
	/** Reads the steps again, while a newer read than the answer failed or waits for a network. */
	onRetry: (() => void) | undefined;
	project: JsonConsoleProject;
	slug: string;
	busy: boolean;
	onPress: (press: Press) => void;
}) => {
	const { api } = useProject();
	const manage = () => props.project.permissions.manage;
	const organization = () => props.project.organization;
	const now = createServerClock(
		() => ({ now: props.setup.now, at: props.at }),
		() => props.onRetry !== undefined,
	);
	// Only a reader who may invite is offered to, in place of a page that refuses them.
	const mayInvite = useQueryResult(() => ({
		...mayInviteQuery(api, organization()),
		enabled: manage() && needsPush(props.setup),
	}));
	const strip = () =>
		stripOf(props.setup, {
			slug: props.slug,
			members: `${ORGANIZATIONS_PATH}/${organization().slug}/members`,
			acts: manage(),
			now: now(),
			mayInvite: mayInvite().data === true,
		});
	const current = () => strip().cells[strip().current];
	return (
		<>
			<a class="su-strip-link" href={setupPagePath(props.slug)}>
				<ol>
					<Index each={strip().cells}>
						{(cell) => (
							<li class="su-cell" style={{ "flex-basis": ROOM[cell().step] }}>
								<Words cell={cell()} />
							</li>
						)}
					</Index>
				</ol>
				<span class="su-strip-short">
					<Show when={current()}>
						{(cell) => (
							<span class="su-strip-now">
								<Words cell={cell()} />
								<span class="muted">
									{`${strip().current + 1} of ${strip().cells.length}`}
								</span>
							</span>
						)}
					</Show>
					<span class="su-strip-marks" aria-hidden="true">
						<Index each={strip().cells}>
							{(cell) => <StepMark mark={cell().mark} />}
						</Index>
					</span>
				</span>
				<Icon name="chevron-down" class="su-open" />
			</a>
			<div class="su-strip-act">
				<Switch>
					<Match when={props.onRetry}>
						{(retry) => (
							<>
								<span role="alert">
									<Tag tone="red">Did not load</Tag>
								</span>
								<Button onClick={() => retry()()}>Retry</Button>
							</>
						)}
					</Match>
					<Match when={!manage()}>
						<ReadOnly />
					</Match>
					<Match when={strip().action}>
						{(action) => (
							<StepAction
								action={action()}
								primary={strip().primary}
								busy={props.busy}
								onPress={props.onPress}
							/>
						)}
					</Match>
				</Switch>
			</div>
		</>
	);
};

const Words = (props: { cell: Cell }) => (
	<>
		<StepMark mark={props.cell.mark} />
		<b>{props.cell.name}</b>
		<small title={props.cell.text}>{props.cell.text}</small>
	</>
);

/** The room of each step, for its name and its longest words, so no state moves another step. */
const ROOM: Record<Cell["step"], string> = {
	approved: "128px",
	key: "156px",
	ci_access: "187px",
	repository_linked: "216px",
	baseline: "118px",
	pull_request: "160px",
	checked: "148px",
};

/** A step's report once the list has all of it: one that came with its results is read again when they are in, and the list asks after a job by itself. */
const reportOf = ({ run, state }: SetupSteps["steps"][number]) =>
	run && (run.job || state !== "active") ? [run.report] : [];
