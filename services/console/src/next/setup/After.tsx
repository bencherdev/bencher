import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Skeleton from "@bencherdev/ui/Skeleton";
import { useQueryClient } from "@tanstack/solid-query";
import {
	Match,
	Show,
	Switch,
	createEffect,
	createMemo,
	createSignal,
	on,
	onCleanup,
} from "solid-js";
import type {
	JsonConsoleProject,
	JsonGitHubLinkUrls,
	JsonNewCiAccess,
	JsonProjectKeyCreated,
	JsonUpdateProjectSetup,
} from "../../types/bencher";
import { ORGANIZATIONS_PATH, connectionsPath } from "../paths";
import { useProject } from "../project";
import { useQueryResult } from "../query";
import { relativeTime } from "../reports/format";
import type { Revoke } from "../settings/KeyList";
import type { KeyRow } from "../settings/keys";
import { answerFor, compareAnswer, keepAnswer } from "./answer";
import Block from "./Block";
import { failureOf } from "./failure";
import type FirstResult from "./FirstResult";
import FirstRun from "./FirstRun";
import Invite from "./Invite";
import Key from "./Key";
import LazyHand from "./LazyHand";
import { away, startTrip, takeLeft } from "./left";
import Page, { ReadOnly, Wait } from "./Page";
import {
	type Server,
	detachPrompt,
	dropKeyPrompt,
	resumePrompt,
} from "./prompt";
import {
	type SetupSteps,
	mayInviteQuery,
	projectPath,
	setupPath,
	setupQuery,
	stepsQuery,
} from "./query";
import { isKeyReplaced, isReplacedKeyOpen } from "./replaced";
import {
	type Press,
	failureOfSteps,
	isKeyLeft,
	isRunning,
	needsLink,
	needsPush,
	ownName,
	primaryOf,
	rowsOf,
} from "./steps";
import Steps, { Tag } from "./Steps";
import Tabs, { type Way } from "./Tabs";
import Unread from "./Unread";

const SECOND = 1_000;

/** A setup that somebody approved: how far it has come, and what it needs now. */
const After = (props: {
	setup: SetupSteps;
	/** When the browser got the answer. */
	at: number;
	/** Reads the steps again, while a newer read than the answer failed. */
	unread: (() => void) | undefined;
	project: JsonConsoleProject;
	server: Server;
	way: Way;
	onWay: (way: Way) => void;
	/** The harness that the reader chose in By hand. */
	harness: string | undefined;
	onHarness: (harness: string) => void;
	/** Hears whether the page shows a key that nothing else has. */
	onHold?: ((holds: boolean) => void) | undefined;
}) => {
	const { api, slug: current } = useProject();
	// The page is one project's. A press can end once the reader has gone to another one's.
	const slug = current();
	let isLeft = false;
	onCleanup(() => {
		isLeft = true;
	});
	const client = useQueryClient();
	const steps = stepsQuery(api, slug);
	const manage = () => props.project.permissions.manage;
	const organization = () => props.project.organization;
	const project = () => props.project.project.slug;
	const acts = () => manage() && props.setup.closed === undefined;
	let heading: HTMLHeadingElement | undefined;

	// Each age counts from the server's time, so a wrong clock of the browser shows nothing wrong.
	// Once a read failed, nobody knows what came since, so each stays as the last answer had it.
	const [tick, setTick] = createSignal(Date.now());
	const clock = setInterval(() => setTick(Date.now()), SECOND);
	onCleanup(() => clearInterval(clock));
	const now = () =>
		Date.parse(props.setup.now) +
		(props.unread ? 0 : Math.max(0, tick() - props.at));
	const ago = (time: string) => relativeTime(Date.parse(time), now());

	/** The key that this page made, which nothing else has, and when. */
	const [made, setMade] = createSignal<{
		key: JsonProjectKeyCreated;
		at: number;
	}>();
	/** The same, until CI works with it or without it, or another tab made one in its place. */
	const key = () => {
		const mine = made();
		const isUnread = mine !== undefined && props.at <= mine.at;
		const isWaiting =
			props.setup.key?.uuid === mine?.key.uuid &&
			(props.setup.steps.some(({ reason }) => reason === "created") ||
				// Nothing shows it again, so it stays unless a runner makes it needless.
				(isReplacedKeyOpen(props.setup) && !hasRunner()));
		return isUnread || isWaiting ? mine?.key : undefined;
	};

	createEffect(() => props.onHold?.(key() !== undefined));
	onCleanup(() => props.onHold?.(false));

	createEffect(
		on(
			() => props.setup,
			(setup) => compareAnswer(slug, setup),
		),
	);
	const answer = () => answerFor(slug);

	// Only a reader who may invite is offered to, in place of a page that refuses them.
	const mayInvite = useQueryResult(() => ({
		...mayInviteQuery(api, organization()),
		enabled: acts() && (needsPush(props.setup) || props.setup.push === false),
	}));
	const members = () => `${ORGANIZATIONS_PATH}/${organization().slug}/members`;
	/** Where the reader invites somebody who can push, unless the row of the link or the form at the end does it. */
	const invite = () =>
		mayInvite().data && !needsPush(props.setup) && !isChecked()
			? members()
			: undefined;

	// On a server with no runner for bare metal the workflows run the benchmarks
	// themselves and sign in with the key, whatever the CI access says. So nothing
	// asks for a late change, or for the end of the key, before the page knows.
	const needsFacts = () =>
		acts() &&
		(props.setup.change !== undefined ||
			isKeyLeft(props.setup) ||
			isKeyReplaced(props.setup));
	const facts = useQueryResult(() => ({
		...setupQuery(api, slug),
		enabled: needsFacts(),
	}));
	const hasRunner = () => {
		const { data } = facts();
		return data && data.bare_metal !== undefined;
	};
	const change = () => (hasRunner() ? props.setup.change : undefined);
	/** Reads again what the page could not read, if anything. By hand has a Retry of its own. */
	const unread = () =>
		props.unread ??
		(needsFacts() && facts().isError && (isChecked() || way() === "agent")
			? () => void facts().refetch()
			: undefined);

	const rows = createMemo(() =>
		rowsOf(props.setup, {
			slug,
			members: members(),
			acts: acts(),
			now: now(),
			answer: answer(),
			mayInvite: mayInvite().data === true,
			holdsKey: key() !== undefined,
			// By hand, the workflows of a server with no runner sign in with the key, whatever took its place.
			needsKey: hasRunner() === false && isReplacedKeyOpen(props.setup),
			byHand: props.way === "hand",
			hasRunner: hasRunner(),
		}),
	);
	const isChecked = () => props.setup.checked !== undefined;
	const primary = () => (acts() ? primaryOf(rows(), isChecked()) : undefined);

	const [busy, setBusy] = createSignal(false);
	const [failure, setFailure] = createSignal("");
	/** Do `work`, or say that it `failed`, and read the steps again: a refusal can have changed them too. */
	const press = async (failed: string, work: () => Promise<unknown>) => {
		setBusy(true);
		setFailure("");
		try {
			await work();
		} catch (error) {
			setFailure(failureOf(error, failed));
		}
		await client.invalidateQueries({ queryKey: steps.queryKey });
		setBusy(false);
		// A press turns its button off, and its answer can take it away.
		if (document.activeElement === document.body) {
			heading?.focus();
		}
	};
	/** The lists of keys in Settings read again when they next show. */
	const forgetKeys = () =>
		client.invalidateQueries({ queryKey: ["console", "keys", slug] });

	const makeKey = () =>
		press("Bencher did not make the key", async () => {
			const { data } = await api.send<JsonProjectKeyCreated>(
				"POST",
				`${setupPath(slug)}/key`,
			);
			if (!data?.key) {
				throw new Error("The answer has no key");
			}
			setMade({ key: data, at: Date.now() });
			void forgetKeys();
		});
	const [revoking, setRevoking] = createSignal<{
		target: KeyRow;
		Dialog: typeof Revoke;
	}>();
	/** The button that asked for the dialog. The browser forgets it, since it is off while the key loads. */
	let opener: HTMLButtonElement | undefined;
	const askToRevoke = (button: HTMLButtonElement) => {
		opener = button;
		return press("The key did not load", async () => {
			const [Dialog, { data: target }] = await Promise.all([
				// Reading only this export spares the bundler a namespace object.
				import("../pages/Settings").then(({ Revoke }) => Revoke),
				api.get<KeyRow>(`${projectPath(slug)}/keys/${props.setup.key?.uuid}`),
			]);
			setRevoking({ target, Dialog });
		});
	};
	const dismiss = () => {
		setRevoking(undefined);
		opener?.focus();
	};
	const revoke = ({ uuid }: KeyRow) => {
		setRevoking(undefined);
		return press("Not revoked", async () => {
			await api.send("DELETE", `${projectPath(slug)}/keys/${uuid}`);
			void forgetKeys();
		});
	};
	const repository = () =>
		props.setup.ci.repository ?? ownName(props.setup) ?? "";
	const grant = () =>
		press(`Bencher did not give ${repository()} CI access`, () => {
			const access: JsonNewCiAccess = { repository: repository() };
			return api.send("PUT", `${projectPath(slug)}/ci`, access);
		});
	const leave = (to: keyof JsonGitHubLinkUrls) =>
		press("Bencher did not start the link", async () => {
			const url = await startTrip(api, slug, to);
			if (isLeft) {
				takeLeft();
				return;
			}
			keepAnswer(slug, undefined);
			away.to(url);
		});
	const reopen = () =>
		press("Bencher did not reopen the setup", () => {
			const update: JsonUpdateProjectSetup = { closed: false };
			return api.send("PATCH", setupPath(slug), update);
		});
	const PRESSES: Record<Press, (button: HTMLButtonElement) => Promise<void>> = {
		key: makeKey,
		revoke: askToRevoke,
		grant,
		install: () => leave("install"),
		authorize: () => leave("authorize"),
	};

	const failed = () => failureOfSteps(props.setup, slug);
	/** The report of the baseline, until the pull request has one. */
	const firstReport = () => {
		const done = (name: string) =>
			props.setup.steps.find(
				({ step, state }) => step === name && state === "done",
			);
		return done("pull_request") ? undefined : done("baseline")?.run?.report;
	};
	// It brings the console's number formats, which nothing else on the page needs.
	const [Result, setResult] = createSignal<typeof FirstResult>();
	createEffect(() => {
		if (acts() && firstReport() && !Result()) {
			import("./FirstResult")
				.then(({ default: view }) => setResult(() => view))
				.catch(() => {});
		}
	});
	const isMissing = () =>
		answer()?.kind === "missing" && needsLink(props.setup);
	const prompt = () => {
		const { setup, server } = props;
		if (setup.quiet) {
			return {
				title: "Prompt",
				text: resumePrompt(server, project(), failed()),
			};
		}
		if (failed()) {
			return undefined;
		}
		const branch = setup.default_branch;
		switch (change()) {
			case "detach":
				return {
					title: "Prompt · detached jobs",
					text: detachPrompt(server, project(), branch),
				};
			case "drop_key":
				return {
					title: "Prompt · no key",
					text: dropKeyPrompt(server, project(), branch),
				};
		}
		return undefined;
	};
	/** Whether only a command is left that no agent is asked for: the one that deletes the key's secret. */
	const isKeyAlone = () =>
		isChecked() &&
		props.setup.change === undefined &&
		isKeyLeft(props.setup) &&
		hasRunner();
	/** The one way that is left after Checked, unless both are. */
	const only = () => (isKeyAlone() ? "hand" : undefined);
	const way = () => only() ?? props.way;
	const last = () => `Last request ${ago(props.setup.last_request)}`;
	const waitsForFork = () =>
		props.setup.steps.some(({ reason }) => reason === "from_fork");

	return (
		<Page
			name={ownName(props.setup) ?? props.project.project.name}
			ref={(element) => {
				heading = element;
			}}
			steps={
				<Steps
					rows={rows()}
					primary={primary()}
					busy={busy()}
					onPress={(press, button) => void PRESSES[press](button)}
				/>
			}
		>
			<Show when={unread()}>{(retry) => <Unread onRetry={retry()} />}</Show>
			<Show when={failure()}>
				<Banner status="error" role="alert">
					{failure()}
				</Banner>
			</Show>
			<Show when={props.setup.closed}>
				{(closed) => (
					<div class="su-line">
						<Tag tone="gray">Closed</Tag>
						<span>{closed().user}</span>
						<span class="muted">{ago(closed().at)}</span>
						<Show when={manage()}>
							<span class="spacer" />
							<Button disabled={busy()} onClick={() => void reopen()}>
								Reopen
							</Button>
						</Show>
					</div>
				)}
			</Show>
			<Show when={!manage()}>
				<ReadOnly />
			</Show>
			<Show when={acts()}>
				<Show when={failed()}>
					{(failed) => (
						<Banner status="error" role="alert">
							<div class="su-line">
								<b class={failed().code ? "mono" : undefined}>
									{failed().code ?? "No results"}
								</b>
								<span class="spacer" />
								<Show when={failed().run}>
									{(run) => <a href={run()}>Run</a>}
								</Show>
								<a href={docsOf(failed().code)}>Docs</a>
							</div>
						</Banner>
					)}
				</Show>
				<Show when={key()}>
					{(key) => (
						<Key
							provider={props.setup.provider}
							value={key().key}
							stores={props.setup.push !== false}
							invite={invite()}
							primary={primary() === "key"}
						/>
					)}
				</Show>
				<Show when={firstReport()}>
					{(report) => (
						<Show when={Result()} fallback={<Skeleton size="card" />} keyed>
							{(Result) => (
								<Result api={api} project={slug} report={report()} />
							)}
						</Show>
					)}
				</Show>
				<Show when={isMissing()}>
					<div class="su-line">
						<span class="mono">{ownName(props.setup)}</span>
						<span class="muted">Not offered by GitHub</span>
						<span class="spacer" />
						<a href={connectionsPath(slug)}>Another repository</a>
					</div>
				</Show>
				<Show when={isChecked()}>
					<Invite api={api} organization={organization()} />
				</Show>
				<Show when={!isChecked() || change() || isKeyAlone()}>
					<Tabs way={way()} only={only()} onWay={props.onWay}>
						<Switch>
							<Match when={isRunning(props.setup)}>
								<Wait mark="now" text="Waiting for the runner" last={last()} />
							</Match>
							<Match
								when={!isChecked() && (way() === "hand" || waitsForFork())}
							>
								<Wait text={last()} />
							</Match>
							<Match when={!isChecked()}>
								<Wait
									mark={props.setup.quiet ? "hold" : "now"}
									// The row of a step that waits says it already. A failed one shows its error.
									text={
										props.setup.quiet && failed()
											? "Check your agent"
											: "Waiting for the agent"
									}
									last={last()}
								/>
							</Match>
						</Switch>
						<Show when={way() === "agent" && prompt()}>
							{(prompt) => (
								<Block
									title={prompt().title}
									text={prompt().text}
									primary={primary() === undefined}
								/>
							)}
						</Show>
						<Show when={way() === "hand"}>
							<Show
								// A version 0 project refuses the thresholds of the commands.
								when={props.project.project.bmf_version !== 0}
								fallback={<FirstRun version={0} server={props.server} manage />}
							>
								<LazyHand
									api={api}
									slug={slug}
									project={project()}
									server={props.server}
									setup={props.setup}
									// The key that the page shows has it already.
									invite={key() ? undefined : invite()}
									harness={props.harness}
									onHarness={props.onHarness}
								/>
							</Show>
						</Show>
					</Tabs>
				</Show>
			</Show>
			<Show when={revoking()} keyed>
				{({ target, Dialog }) => (
					<Dialog
						target={target}
						consequence="Every run that uses it stops reporting, for good."
						action="Revoke key"
						onDismiss={dismiss}
						onRevoke={() => void revoke(target)}
					/>
				)}
			</Show>
		</Page>
	);
};

export default After;

/** The page of an error's code. A run with no results has none: its filter, its output, or its adapter is wrong. */
const docsOf = (code: string | undefined) =>
	code === undefined
		? "/docs/concepts/adapters/"
		: `/docs/reference/errors/${encodeURIComponent(code)}/`;
