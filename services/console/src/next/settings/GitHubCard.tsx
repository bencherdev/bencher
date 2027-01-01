import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import EmptyState from "@bencherdev/ui/EmptyState";
import Timestamp from "@bencherdev/ui/Timestamp";
import Token from "@bencherdev/ui/Token";
import { useQueryClient } from "@tanstack/solid-query";
import {
	For,
	Index,
	Match,
	Show,
	Switch,
	createMemo,
	createSignal,
	onCleanup,
} from "solid-js";
import type {
	JsonGitHubLinkUrls,
	JsonGitHubRepository,
	JsonNewCiAccess,
	JsonNewLinkedRepository,
	JsonProjectCi,
	JsonProjectGitHub,
} from "../../types/bencher";
import { type Api, ApiError } from "../api";
import { absoluteTime } from "../reports/format";
// Through Settings' chunk, which keeps the modules both share in one file.
import { failureOf } from "../pages/Settings";
import { type Granted, linkRepository } from "../setup/link";
import { type Plain, projectPath } from "../setup/query";
import Confirm, { type Asked, type Ending } from "./Confirm";
import { away, githubQuery, hold } from "./Connections";
import {
	type Access,
	type Linked,
	type Press,
	type Reads,
	type Row,
	changeEnds,
	holderOf,
	linkEnds,
	linkGrants,
	linkOf,
	liveOf,
	nameOf,
	rowsOf,
	waitingOf,
} from "./connections";

type Repository = Plain<JsonGitHubRepository>;

/** Each row that a press belongs to, where its failure shows. */
type Place = "link" | "access" | "setup";

/** The project's link to GitHub and its CI access, with each button in the row that it changes. */
const GitHubCard = (props: {
	api: Api;
	slug: string;
	reads: Reads;
	/** The repositories that GitHub listed as the reader came back. */
	listed: Repository[] | undefined;
	retry: Record<keyof Reads, () => Promise<unknown>>;
	reread: () => Promise<unknown>;
	/** The button that had the focus is gone. */
	onLost: () => void;
}) => {
	const { api, slug } = props;
	const client = useQueryClient();
	let isLeft = false;
	onCleanup(() => {
		isLeft = true;
	});
	// The setup has the server's time, so a wrong clock of the browser shows no wrong age.
	const now = createMemo(() => {
		const said = props.reads.steps?.setup?.now;
		return said === undefined ? Date.now() : Date.parse(said);
	});
	const rows = createMemo(() =>
		rowsOf(props.reads, now(), props.listed !== undefined),
	);
	const live = () => liveOf(props.reads, now());
	const linked = () => linkOf(props.reads);

	const [busy, setBusy] = createSignal(false);
	const [failure, setFailure] = createSignal<{ place: Place; text: string }>();
	const [asked, setAsked] = createSignal<Asked>();
	const fail = (place: Place, failed: string, error: unknown) =>
		setFailure({ place, text: outcomeOf(error, failed) });
	/** The row that shows a failure, also once its own one is gone. */
	const failedRow = () => {
		const has = (id: Row["id"]) => rows().some((row) => row.id === id);
		switch (failure()?.place) {
			case "link":
				return has("status") ? "status" : "repository";
			case "setup":
				return has("setup") ? "setup" : "access";
			case "access":
				return "access";
		}
		return undefined;
	};

	const press = async (work: () => Promise<unknown>) => {
		setBusy(true);
		setFailure(undefined);
		await work();
		setBusy(false);
		// The answer to a press can take its button away.
		if (!isLeft && document.activeElement === document.body) {
			props.onLost();
		}
	};
	/** Do `work`, or say that it `failed`, and read all again: a refusal can have changed them too. */
	const change = (place: Place, failed: string, work: () => Promise<unknown>) =>
		press(async () => {
			try {
				await work();
			} catch (error) {
				fail(place, failed, error);
			}
			await props.reread();
		});

	const leave = (to: keyof JsonGitHubLinkUrls) =>
		press(async () => {
			try {
				const { data } = await api.get<JsonGitHubLinkUrls>(
					`${projectPath(slug)}/github/urls`,
				);
				if (!isLeft) {
					away.to(data[to]);
				}
			} catch (error) {
				fail("link", "Bencher did not start the link", error);
			}
		});

	const link = (repository: Repository, { full_name, grant }: Granted) =>
		change("link", `Bencher did not link ${full_name}`, async () => {
			try {
				if (linkGrants(props.reads, repository)) {
					const { refused } = await linkRepository(api, slug, {
						full_name,
						grant,
					});
					if (refused !== undefined) {
						fail(
							"access",
							`Bencher did not give ${full_name} CI access`,
							refused,
						);
					}
				} else {
					const body: JsonNewLinkedRepository = { grant };
					await api.send("PUT", `${projectPath(slug)}/github`, body);
				}
			} finally {
				// Linked or refused, the list is spent: a refusal starts over at Link repository.
				hold(undefined);
			}
		});

	/** End the link that the reader confirmed. The request names none, and another tab can have made another one since. */
	const unlink = ({ full_name, linked }: Linked) =>
		change("link", `Bencher did not unlink ${full_name}`, async () => {
			const path = `${projectPath(slug)}/github`;
			const { data } = await api.get<JsonProjectGitHub | null>(path);
			const made = data?.linked_repository;
			if (made?.full_name !== full_name || made.linked !== linked) {
				return;
			}
			const { queryKey } = githubQuery(api, slug);
			// A read in flight would land over it.
			await client.cancelQueries({ queryKey });
			client.setQueryData<Plain<JsonProjectGitHub>>(queryKey, {});
			await api.send("DELETE", path);
		});

	const give = (place: Place, failed: string, access: JsonNewCiAccess) =>
		change(place, failed, () =>
			api.send("PUT", `${projectPath(slug)}/ci`, access),
		);
	/** Remove the CI access that the reader confirmed. The request names none, and another tab can have given another one since. */
	const remove = ({ uuid, repository }: Access) =>
		change(
			"access",
			`Bencher did not remove ${repository}'s CI access`,
			async () => {
				const path = `${projectPath(slug)}/ci`;
				const { data } = await api.get<JsonProjectCi | null>(path);
				if (data?.access?.uuid === uuid) {
					await api.send("DELETE", path);
				}
			},
		);

	const askToChange = (repository: string, ends: Ending[], act: () => void) =>
		setAsked({
			title: `Change the repository to ${repository}?`,
			action: "Change",
			ends,
			act,
		});
	const askToRemove = () => {
		const access = live();
		if (access) {
			setAsked({
				title: `Remove CI access for ${access.repository}?`,
				action: "Remove",
				act: () => void remove(access),
			});
		}
	};
	/** The repository of the list that the reader tried to link while another one has the CI access. */
	const [refused, setRefused] = createSignal<string>();
	const holder = (repository: Repository) =>
		holderOf(props.reads, repository, now());
	/** Link a repository of the list, after a question when something ends with it. */
	const askToLink = async (repository: Repository, granted: Granted) => {
		const { full_name } = granted;
		const isUnread = props.reads.steps === undefined;
		if (isUnread && (repository.link === undefined || !holder(repository))) {
			// Only the setup says what the link ends, whether CI access goes with it, and
			// whether one that the API lists with no word is the one that has the project.
			await press(async () => {
				await props.retry.steps();
				if (props.reads.steps === undefined) {
					fail(
						"link",
						`Bencher did not link ${full_name}`,
						new Error("The setup did not load"),
					);
				}
			});
			// A card that the reader has left gets no answer, so it stays unread there.
			if (props.reads.steps === undefined) {
				return;
			}
		}
		if (holder(repository)) {
			setRefused(full_name);
			return;
		}
		const act = () => void link(repository, granted);
		const ends = linkEnds(props.reads, repository);
		if (ends.length > 0) {
			askToChange(full_name, ends, act);
		} else {
			act();
		}
	};

	const PRESSES: Record<Press, (row: Row["id"]) => void> = {
		link: () => void leave("authorize"),
		install: () => void leave("install"),
		unlink: () => {
			const link = linked();
			if (link) {
				setAsked({
					title: `Unlink ${link.full_name}?`,
					action: "Unlink",
					act: () => void unlink(link),
				});
			}
		},
		grant: () => {
			const repository = nameOf(props.reads, now());
			if (repository) {
				void give("access", `Bencher did not give ${repository} CI access`, {
					repository,
				});
			}
		},
		remove: askToRemove,
		change: () => {
			const repository = waitingOf(props.reads);
			if (repository) {
				askToChange(
					repository,
					changeEnds(props.reads, repository, now()),
					() =>
						void give(
							"setup",
							`Bencher did not change the repository to ${repository}`,
							{ repository, replace: true },
						),
				);
			}
		},
		retry: (row) => void press(props.retry[READ_OF[row] ?? "steps"]),
	};

	return (
		<>
			<dl class="formrows">
				{/* By name, so that an answer leaves each row, and its focus, in place. */}
				<For each={rows().map(({ id }) => id)}>
					{(id) => {
						const row = createMemo<Row | undefined>(
							(last) => rows().find((row) => row.id === id) ?? last,
						);
						return (
							<Show when={row()}>
								{(row) => (
									<CardRow
										row={row()}
										busy={busy()}
										failure={failedRow() === id ? failure()?.text : undefined}
										onPress={(press) => PRESSES[press](id)}
									/>
								)}
							</Show>
						);
					}}
				</For>
				<Show when={typeof props.reads.github === "object" && props.listed}>
					{(repositories) => (
						<div class="formrow">
							<dt class="fl">
								<span>Repositories</span>
							</dt>
							<dd>
								<Repositories
									repositories={repositories()}
									busy={busy()}
									holder={(repository) =>
										refused() === repository.full_name
											? holder(repository)
											: undefined
									}
									onLink={(repository, granted) =>
										void askToLink(repository, granted)
									}
									onRemove={askToRemove}
								/>
							</dd>
						</div>
					)}
				</Show>
			</dl>
			<Show when={asked()} keyed>
				{(asked) => (
					<Confirm asked={asked} onDismiss={() => setAsked(undefined)} />
				)}
			</Show>
		</>
	);
};

export default GitHubCard;

/**
 * What did not happen. With no answer of the API nobody knows, and what the
 * card reads next says it. A server error that is no JSON is from what stands
 * before the API.
 */
const outcomeOf = (error: unknown, failed: string) =>
	error instanceof ApiError &&
	((error.status ?? 500) < 500 || error.message.startsWith("{"))
		? failureOf(error, failed)
		: "Bencher did not answer";

/** What a row reads again. */
const READ_OF: Partial<Record<Row["id"], keyof Reads>> = {
	status: "github",
	access: "ci",
	setup: "steps",
};

const CardRow = (props: {
	row: Row;
	busy: boolean;
	failure: string | undefined;
	onPress: (press: Press) => void;
}) => (
	<div class="formrow">
		<dt class="fl">
			<span>{props.row.label}</span>
		</dt>
		<dd>
			<div class="fvalue">
				<Show when={props.row.repository}>
					{(name) => <span class="mono">{name()}</span>}
				</Show>
				<Show when={props.row.token}>
					{(token) => (
						<Token tone={token().tone} dot>
							{token().text}
						</Token>
					)}
				</Show>
				<Show when={props.row.note}>
					{(note) => <span class="muted">{note()}</span>}
				</Show>
				<Show when={props.row.text}>{(text) => <span>{text()}</span>}</Show>
				<Show when={props.row.time}>
					{(time) => (
						<Timestamp
							datetime={time().at}
							title={absoluteTime(Date.parse(time().at))}
						>
							{time().text}
						</Timestamp>
					)}
				</Show>
				<Show when={props.row.actions?.length}>
					<span class="formacts">
						<Index each={props.row.actions}>
							{(action) => (
								<Button
									variant={action().primary ? "primary" : "secondary"}
									disabled={props.busy}
									aria-haspopup={
										ASKS.has(action().press) ? "dialog" : undefined
									}
									aria-label={action().name}
									onClick={() => props.onPress(action().press)}
								>
									{action().label}
								</Button>
							)}
						</Index>
					</span>
				</Show>
			</div>
			<Show when={props.failure}>
				{(failure) => (
					<p class="ferror" role="alert">
						{failure()}
					</p>
				)}
			</Show>
		</dd>
	</div>
);
const ASKS: ReadonlySet<Press> = new Set(["unlink", "remove", "change"]);

/** What a GitHub return listed: a Link for each repository with a grant. */
const Repositories = (props: {
	repositories: Repository[];
	busy: boolean;
	/** Whose CI access the reader's press met, for the repository that they pressed. */
	holder: (repository: Repository) => ReturnType<typeof holderOf>;
	onLink: (repository: Repository, granted: Granted) => void;
	onRemove: () => void;
}) => (
	<Show
		when={props.repositories.length > 0}
		fallback={<EmptyState title="No repositories" />}
	>
		<ul class="ui-list repolist" aria-label="Repositories">
			<For each={props.repositories}>
				{(repository) => (
					<li class="ui-list-item">
						<span class="mono spacer">{repository.full_name}</span>
						<Switch>
							<Match when={!repository.grant}>
								<Token tone="yellow">Approval required</Token>
								<ButtonLink
									size="sm"
									href={repository.installation_url}
									rel="noopener noreferrer"
									aria-label={`Approve on GitHub: ${repository.full_name}`}
								>
									Approve on GitHub
								</ButtonLink>
							</Match>
							<Match when={repository.grant}>
								{(grant) => (
									<>
										<Show when={props.holder(repository)}>
											{(holder) => (
												<Show
													when={holder().name}
													fallback={
														<span role="alert">
															Another repository has CI access
														</span>
													}
												>
													{(name) => (
														<>
															<span role="alert">
																<span class="mono">{name()}</span> has CI access
															</span>
															<Button
																size="sm"
																disabled={props.busy}
																aria-haspopup="dialog"
																aria-label={`Remove CI access for ${name()}`}
																onClick={() => props.onRemove()}
															>
																Remove
															</Button>
														</>
													)}
												</Show>
											)}
										</Show>
										<Button
											size="sm"
											disabled={props.busy}
											aria-label={`Link ${repository.full_name}`}
											onClick={() =>
												props.onLink(repository, {
													full_name: repository.full_name,
													grant: grant(),
												})
											}
										>
											Link
										</Button>
									</>
								)}
							</Match>
						</Switch>
					</li>
				)}
			</For>
		</ul>
	</Show>
);
