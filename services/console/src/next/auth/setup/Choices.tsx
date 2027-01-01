import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Heading from "@bencherdev/ui/Heading";
import {
	For,
	type JSX,
	Match,
	Show,
	Switch,
	createEffect,
	createMemo,
	createResource,
	createSignal,
	createUniqueId,
	onCleanup,
} from "solid-js";
import type {
	JsonOAuthAuthorization,
	JsonSession,
	JsonSetupOptions,
	Visibility,
} from "../../../types/bencher";
import {
	type Approved,
	DELETED,
	FREE,
	NO_ACCESS,
	type Others,
	type Plan,
	type Refusal,
	type Selection,
	type Target,
	canBePrivate,
	choiceOf,
	isGivenCi,
	pickPlan,
	pickProject,
	pickRepository,
	pickVisibility,
	planFacts,
	planOf,
	proFacts,
	projectGroups,
	projectLine,
	projectOf,
	repositoryLine,
	repositoryName,
	visibilityName,
} from "./choice";
import type { SetupEffects } from "./effects";
import { createPress } from "./focus";
import { Can, Device, Fact, Row } from "./rows";
import Unrecorded from "./Unrecorded";

const PUBLIC = "public" as Visibility;
const PRIVATE = "private" as Visibility;

/** What a setup is for: its repository, its project, and the project's visibility and plan. */
const Choices = (props: {
	authorization: JsonOAuthAuthorization | undefined;
	options: JsonSetupOptions;
	selection: Selection;
	refused: Refusal | undefined;
	/** Whether this takes the place of what the person was reading. */
	focus: boolean;
	unpaid: string | undefined;
	session: JsonSession | undefined;
	busy: boolean;
	effects: SetupEffects;
	onSelect: (selection: Selection) => void;
	onApprove: (approved: Approved) => void;
	onDeny: () => void;
	onSignOut: () => void;
	onAgain: () => void;
}) => {
	const repository = () =>
		props.options.repositories.find(
			({ repository }) => repository === props.selection.repository,
		);
	const setup = () => props.authorization?.setup;

	// The person's other projects come after the choices, which do not wait for them.
	const [others] = createResource(
		() => props.session?.user.uuid,
		async (user): Promise<Others | undefined> => {
			const reply = await props.effects.projects(user);
			return reply.ok ? reply.data : undefined;
		},
	);
	const listed = () => (others.state === "ready" ? others() : undefined);
	const groups = createMemo(() =>
		projectGroups(props.options, props.selection, listed()),
	);
	const chosen = () => {
		const at = key(props.selection.project);
		return groups()
			.flatMap(({ projects }) => projects)
			.find(({ target }) => key(target) === at);
	};
	const project = () => projectOf(props.options, props.selection);
	/** A project that the checkout does not lead to, whose facts the options leave out. */
	const elsewhere = () => {
		const { project: target } = props.selection;
		return target.kind === "project" && !project() ? target.uuid : undefined;
	};
	const [found, { refetch }] = createResource(elsewhere, (uuid) =>
		props.effects.facts(uuid),
	);
	const read = () =>
		elsewhere() !== undefined && found.state === "ready" ? found() : undefined;
	const facts = () => {
		const reply = read();
		return reply?.ok ? reply.data : undefined;
	};
	const visibility = () => project()?.visibility ?? facts()?.visibility;

	const refusedOn = (row: Refusal["row"]) =>
		props.refused?.row === row ? props.refused.text : undefined;
	/** Why the chosen project cannot be approved, by the server's answer or by its facts. */
	const refusal = () => {
		const reply = read();
		return (
			refusedOn("project") ??
			(reply && !reply.ok ? unreadText(reply.status) : undefined)
		);
	};
	/** What Approve sends: only what the rows show, with all that an approval does. */
	const choice = () =>
		chosen() !== undefined &&
		refusal() === undefined &&
		(elsewhere() === undefined || facts() !== undefined)
			? choiceOf(props.options, props.selection)
			: undefined;
	const plan = () => planOf(props.options, props.selection);
	const isNew = () => props.selection.project.kind === "new";
	const isOff = () => props.selection.project.kind === "none";
	const isUnfinished = () =>
		(setup()?.state as string | undefined) === "checkout" &&
		isNew() &&
		props.selection.pro &&
		plan()?.kind === "cards" &&
		props.options.checkout?.paid !== true;
	/** The only repository is a fact, unless it is another one than what was approved before. */
	const choosesRepository = () => {
		const { repositories, selected } = props.options;
		const [first, second] = repositories;
		return (
			second !== undefined ||
			(first !== undefined && first.repository !== selected.repository)
		);
	};

	let rows: HTMLDListElement | undefined;
	let heading: HTMLHeadingElement | undefined;
	let again: HTMLButtonElement | undefined;
	/** The control of the row that the refusal is about. */
	const control = () => {
		const row = props.refused && ROWS[props.refused.row];
		return row ? rows?.querySelector<HTMLElement>(row) : undefined;
	};
	const press = createPress(
		() => props.busy,
		() => (props.focus ? [control(), heading] : []),
	);
	const answer = (event: MouseEvent, work: () => void) =>
		press(event, work, (button) => [control(), button, heading]);

	const Segment = (segment: { visibility: Visibility; isOff: boolean }) => (
		<label class="ui-segment" data-off={segment.isOff ? "" : undefined}>
			<input
				type="radio"
				name="setup-visibility"
				value={segment.visibility}
				checked={segment.visibility === props.selection.visibility}
				disabled={props.busy || segment.isOff}
				onChange={() =>
					props.onSelect(
						pickVisibility(props.options, props.selection, segment.visibility),
					)
				}
			/>
			{visibilityName(segment.visibility)}
		</label>
	);

	return (
		<>
			<Heading level={1} size="xl" tabIndex={-1} ref={heading}>
				Set up Bencher
			</Heading>
			<dl ref={rows}>
				<Device name={props.authorization?.device} />
				<Show
					when={choosesRepository()}
					fallback={
						<Fact
							label="repository"
							name={repositoryNameOf(repository())}
							line={repositoryLineOf(props.options, repository(), setup())}
						/>
					}
				>
					<Row label="repository" needs={repository() === undefined}>
						<Pick
							label="Repository"
							disabled={props.busy}
							name={repository() && repositoryNameOf(repository())}
							line={repositoryLineOf(props.options, repository(), setup())}
							onPick={(repository) =>
								props.onSelect(
									pickRepository(props.options, props.selection, repository),
								)
							}
						>
							<Show when={!repository()}>
								<option value="" disabled selected>
									Choose a repository
								</option>
							</Show>
							<For each={props.options.repositories}>
								{(listed) => (
									<option
										value={listed.repository}
										selected={listed.repository === props.selection.repository}
									>
										{repositoryName(listed)}
									</option>
								)}
							</For>
						</Pick>
					</Row>
				</Show>
				<Row
					label="project"
					needs={refusal() === undefined && (isOff() || chosen() === undefined)}
				>
					<Pick
						label="Project"
						disabled={props.busy}
						name={chosen()?.name}
						line={projectLine(
							props.options,
							props.selection,
							listed(),
							facts(),
						)}
						refused={refusal()}
						onAgain={refusal() === UNREAD ? () => void refetch() : undefined}
						onPick={(value) => {
							const picked = groups()
								.flatMap(({ projects }) => projects)
								.find(({ target }) => key(target) === value);
							if (picked) {
								props.onSelect(
									pickProject(props.options, props.selection, picked.target),
								);
							}
						}}
					>
						<Show when={!chosen()}>
							<option value="" disabled selected>
								Choose a project
							</option>
						</Show>
						<For each={groups()}>
							{(group) => (
								<optgroup label={group.label}>
									<For each={group.projects}>
										{(listed) => (
											<option
												value={key(listed.target)}
												disabled={listed.disabled}
												selected={
													key(listed.target) === key(props.selection.project)
												}
											>
												{listed.name}
											</option>
										)}
									</For>
								</optgroup>
							)}
						</For>
					</Pick>
				</Row>
				<Row
					label="visibility"
					needs={isNew() && props.selection.visibility === undefined}
				>
					<Show
						when={props.selection.project.kind !== "project"}
						fallback={
							<div class="su-fact" data-of="segmented">
								<Show when={visibility()}>
									{(visibility) => visibilityName(visibility())}
								</Show>
							</div>
						}
					>
						<div
							role="radiogroup"
							class="ui-segmented"
							data-full=""
							aria-label="Visibility"
						>
							<Segment visibility={PUBLIC} isOff={isOff()} />
							<Segment
								visibility={PRIVATE}
								isOff={!canBePrivate(props.options, props.selection)}
							/>
						</div>
					</Show>
				</Row>
				<Show when={plan()}>
					{(plan) => (
						<div class="kv su-plans">
							<dt>
								plan
								<Switch>
									<Match when={billingOf(plan())}>
										{(organization) => (
											<span class="su-note">
												<Note>Not active</Note>
												<a
													href={`/console/organizations/${organization()}/billing`}
												>
													Billing
												</a>
											</span>
										)}
									</Match>
									<Match when={refusedOn("plan")}>
										{(refused) => (
											<span role="alert">
												<Note>{refused()}</Note>
											</span>
										)}
									</Match>
									<Match when={isUnfinished()}>
										<Note>Checkout not finished</Note>
									</Match>
								</Switch>
							</dt>
							<dd>
								<Plans
									plan={plan()}
									pro={isNew() ? props.selection.pro : undefined}
									busy={props.busy}
									onPick={(pro) =>
										props.onSelect(
											pickPlan(props.options, props.selection, pro),
										)
									}
								/>
							</dd>
						</div>
					)}
				</Show>
				<Can
					ci={
						isGivenCi(props.options, props.selection, facts())
							? repositoryNameOf(repository())
							: undefined
					}
				/>
				<div class="kv">
					<dt>signed in as</dt>
					<dd>{props.session?.user.email}</dd>
				</div>
			</dl>
			<Unrecorded
				failure={props.unpaid}
				busy={props.busy}
				ref={(button) => {
					again = button;
				}}
				onAgain={(event) =>
					press(event, props.onAgain, (button) => [button, again, heading])
				}
			/>
			<Show when={refusedOn("form")}>
				{(text) => (
					<Banner status="error" role="alert">
						{text()}
					</Banner>
				)}
			</Show>
			<div class="au-row">
				<Button
					size="lg"
					disabled={props.busy}
					onClick={(event) => answer(event, props.onDeny)}
				>
					Deny
				</Button>
				<Button
					variant="primary"
					size="lg"
					disabled={props.busy || choice() === undefined}
					onClick={(event) => {
						const approved = choice();
						if (approved) {
							answer(event, () =>
								props.onApprove({
									choice: approved,
									selection: props.selection,
									name: chosen()?.name,
								}),
							);
						}
					}}
				>
					Approve
				</Button>
			</div>
			<div>
				<button
					type="button"
					class="lnk"
					disabled={props.busy}
					onClick={() => props.onSignOut()}
				>
					Use a different account
				</button>
			</div>
		</>
	);
};

export default Choices;

// The design system's token, select, and segments, by their classes: importing
// `Token` or `Selector` would split it out of the chunk that the console's
// pages load, and a `Segmented` with an option that is off would grow them all.
const Note = (props: { children: JSX.Element }) => (
	<span class="ui-token" data-tone="yellow">
		<span>{props.children}</span>
	</span>
);

/** A select over its line, which has the name whole when the select cuts it. */
const Pick = (props: {
	label: string;
	disabled: boolean;
	/** What is chosen. */
	name: string | undefined;
	line: string | undefined;
	/** What the line says against the choice, in its place. */
	refused?: string | undefined;
	/** Ask for the refusal again. */
	onAgain?: (() => void) | undefined;
	onPick: (value: string) => void;
	children: JSX.Element;
}) => {
	const id = createUniqueId();
	const [select, setSelect] = createSignal<HTMLSelectElement>();
	const isCut = createCut(select, () => props.name);
	const said = (line: string | undefined) =>
		[isCut() ? props.name : undefined, line].filter(Boolean).join(" · ");
	return (
		<>
			<span class="ui-select-wrap su-fill">
				<select
					ref={setSelect}
					class="ui-select"
					data-size="md"
					aria-label={props.label}
					aria-describedby={id}
					disabled={props.disabled}
					onChange={(event) => props.onPick(event.currentTarget.value)}
				>
					{props.children}
				</select>
			</span>
			<span class="su-sub" id={id}>
				<Show when={props.refused} fallback={said(props.line)}>
					{(refused) => (
						<span data-state="no" role="alert">
							{said(refused())}
						</span>
					)}
				</Show>
				<Show when={props.onAgain}>
					{(onAgain) => (
						<button
							type="button"
							class="lnk"
							onClick={() => {
								// The button goes away with the refusal.
								select()?.focus();
								onAgain()();
							}}
						>
							Try again
						</button>
					)}
				</Show>
			</span>
		</>
	);
};

/** Whether `select` is too narrow for `name` in its font, at each width that it gets. */
const createCut = (
	select: () => HTMLSelectElement | undefined,
	name: () => string | undefined,
) => {
	const [room, setRoom] = createSignal<{ width: number; font: string }>();
	const context = document.createElement("canvas").getContext("2d");
	createEffect(() => {
		const element = select();
		if (!element) {
			return;
		}
		const measure = () => {
			const { font, paddingLeft, paddingRight } = getComputedStyle(element);
			const width =
				element.clientWidth -
				Number.parseFloat(paddingLeft) -
				Number.parseFloat(paddingRight);
			setRoom({ width, font });
		};
		const observer = new ResizeObserver(measure);
		observer.observe(element);
		onCleanup(() => observer.disconnect());
		void document.fonts.ready.then(measure);
	});
	return () => {
		const now = room();
		const text = name();
		if (!(context && now) || text === undefined) {
			return false;
		}
		context.font = now.font;
		return context.measureText(text).width > now.width;
	};
};

/** The two plans to choose from, or the one that the organization has. */
const Plans = (props: {
	plan: Plan;
	pro: boolean | undefined;
	busy: boolean;
	onPick: (pro: boolean) => void;
}) => {
	const isOff = () => props.plan.kind === "cards" && props.plan.off;
	const Card = (card: { name: string; facts: string[]; pro: boolean }) => (
		<label class="su-plan" data-off={isOff() ? "" : undefined}>
			<input
				type="radio"
				name="setup-plan"
				checked={props.pro === card.pro}
				disabled={props.busy || isOff()}
				onChange={() => props.onPick(card.pro)}
			/>
			<b>{card.name}</b>
			<Facts facts={card.facts} />
		</label>
	);
	return (
		<Show
			when={props.plan.kind === "cards"}
			fallback={<Current level={levelOf(props.plan)} />}
		>
			<div role="radiogroup" class="su-cards" aria-label="Plan">
				<Card name="Free" facts={FREE} pro={false} />
				<Card
					name="Pro"
					facts={proFacts(props.plan.kind === "cards" && props.plan.trial)}
					pro
				/>
			</div>
		</Show>
	);
};

const Current = (props: { level: string }) => (
	<div class="su-plan" data-only="">
		<span class="toolbar">
			<b>{NAMES[props.level] ?? props.level}</b>
			<span class="newtag">Current</span>
		</span>
		<Facts facts={planFacts(props.level)} />
	</div>
);

const NAMES: Record<string, string> = {
	free: "Free",
	pro: "Pro",
	enterprise: "Enterprise",
};

const Facts = (props: { facts: string[] }) => (
	<ul class="su-facts">
		<For each={props.facts}>{(fact) => <li>{fact}</li>}</For>
	</ul>
);

const levelOf = (plan: Plan) => (plan.kind === "fact" ? plan.level : "");
const billingOf = (plan: Plan) =>
	plan.kind === "fact" ? plan.billing : undefined;

const UNREAD = "Not loaded";
/** Why the facts of a project are not there. */
const unreadText = (status: number | undefined) =>
	status === 403 ? NO_ACCESS : status === 404 ? DELETED : UNREAD;

/** The control of the row that a refusal is about. */
const ROWS: Partial<Record<Refusal["row"], string>> = {
	project: 'select[aria-label="Project"]',
	plan: 'input[name="setup-plan"]:checked',
};

/** An option's value: the same for the same project, whatever its group. */
const key = (target: Target) => {
	switch (target.kind) {
		case "none":
			return target.name === undefined ? "" : `none:${target.name}`;
		case "new":
			return `new:${target.organization ?? ""}`;
		case "project":
			return `project:${target.uuid}`;
	}
};

const repositoryNameOf = (
	repository: JsonSetupOptions["repositories"][number] | undefined,
) => (repository ? repositoryName(repository) : "None");

const repositoryLineOf = (
	{ repositories }: JsonSetupOptions,
	repository: JsonSetupOptions["repositories"][number] | undefined,
	setup: JsonOAuthAuthorization["setup"],
) => repository && repositoryLine(repositories, repository, setup?.proposal);
