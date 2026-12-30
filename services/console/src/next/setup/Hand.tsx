import Skeleton from "@bencherdev/ui/Skeleton";
import {
	type Component,
	For,
	Index,
	Match,
	Show,
	Switch,
	createMemo,
	createUniqueId,
} from "solid-js";
import type { Api } from "../api";
import { projectPath } from "../paths";
import { useQueryResult } from "../query";
import type Block from "./Block";
import {
	type HandBlock,
	type HandServer,
	blocksOf,
	isUnfit,
	kindOf,
} from "./commands";
import { CRITERION, HARNESSES } from "./harnesses";
import type NeedsPush from "./NeedsPush";
import { type SetupSteps, setupQuery } from "./query";

/** The commands and the files of the steps that are left, for a reader who has no agent. */
const Hand = (props: {
	api: Api;
	/** The project as the page's address names it. */
	slug: string;
	project: string;
	server: HandServer;
	setup: SetupSteps;
	/** Where the reader invites somebody who can push, unless the page has that elsewhere. */
	invite: string | undefined;
	/** The page of the harness that the reader chose, which the page remembers. */
	harness: string | undefined;
	onHarness: (harness: string) => void;
	/** What the page draws with too. */
	parts: {
		Block: typeof Block;
		NeedsPush: typeof NeedsPush;
		NotLoaded: Component<{ onRetry: () => void }>;
	};
}) => {
	const { Block, NeedsPush, NotLoaded } = props.parts;
	const id = createUniqueId();
	const facts = useQueryResult(() => setupQuery(props.api, props.slug));
	const harness = () => props.harness ?? CRITERION;
	return (
		<Switch fallback={<Skeleton size="card" />}>
			<Match when={facts().data}>
				{(facts) => {
					const bareMetal = () => facts().bare_metal;
					const kind = createMemo(() =>
						kindOf(props.setup, {
							server: props.server,
							project: props.project,
							bareMetal: bareMetal(),
						}),
					);
					const blocks = createMemo(() => blocksOf(props.setup, kind()));
					/** The commands of another harness are on its page in the docs. */
					const shown = () =>
						harness() === CRITERION
							? blocks()
							: blocks().filter(({ isForAll }) => isForAll);
					const unfit = () => isUnfit(props.setup, kind());
					/** The commands' own places, which a note and what somebody else does are not among. */
					const numberOf = (index: number) =>
						shown()
							.slice(0, index + 1)
							.filter(isMine).length;
					const isFirstOther = (index: number) =>
						shown().findIndex(({ needsPush }) => needsPush) === index;
					return (
						<Show when={blocks().length > 0 || unfit()}>
							<Show when={blocks().some(({ isForAll }) => !isForAll)}>
								<div class="field">
									<label class="flab" for={id}>
										Harness
									</label>
									{/* The design system's Selector, which would leave the chunk of the pages that have it. */}
									<span class="ui-select-wrap su-fill">
										<select
											id={id}
											class="ui-select"
											data-size="md"
											onChange={(event) =>
												props.onHarness(event.currentTarget.value)
											}
										>
											<For each={HARNESSES}>
												{({ label, href }) => (
													<option value={href} selected={href === harness()}>
														{label}
													</option>
												)}
											</For>
										</select>
									</span>
								</div>
							</Show>
							<Show when={shown().some(({ needsKey }) => needsKey)}>
								<div class="su-line">
									<span>Key</span>
									<span class="spacer" />
									<a href={`${projectPath(props.slug)}keys`}>Create key</a>
								</div>
							</Show>
							{/* By place, so an answer that changes no command leaves what the reader selected. */}
							<Index each={shown()}>
								{(block, index) => (
									<Switch
										fallback={
											<Block
												number={numberOf(index)}
												title={block().title}
												text={block().text}
												isFile={block().isFile}
											/>
										}
									>
										<Match when={block().needsPush}>
											<NeedsPush
												title={block().title}
												text={block().text}
												invite={isFirstOther(index) ? props.invite : undefined}
											/>
										</Match>
										<Match when={block().isNote}>
											<div class="su-line">{block().text}</div>
										</Match>
									</Switch>
								)}
							</Index>
							<Show when={unfit()}>
								<div class="pu-docs">
									<span class="muted">Check:</span>
									<a href="/docs/concepts/testbeds/">Testbed</a>
									<a href="/docs/concepts/thresholds/">Thresholds</a>
									<a href="/docs/concepts/branches/">Start point</a>
								</div>
							</Show>
							<div class="pu-docs">
								<span class="muted">Docs:</span>
								<Show
									when={HARNESSES.find(
										({ href }) => href === harness() && href !== CRITERION,
									)}
								>
									{(other) => <a href={other().href}>{other().label}</a>}
								</Show>
								<a href={GUIDES[props.setup.provider].href}>
									{GUIDES[props.setup.provider].label}
								</a>
								<Show when={bareMetal()}>
									<a href="/docs/concepts/images/">Images</a>
									<a href="/docs/concepts/bare-metal/">Bare metal</a>
								</Show>
							</div>
						</Show>
					);
				}}
			</Match>
			<Match when={facts().error}>
				<NotLoaded onRetry={() => void facts().refetch()} />
			</Match>
		</Switch>
	);
};

export default Hand;

/** Whether the reader does it: no note, and nothing for somebody who can push. */
const isMine = ({ needsPush, isNote }: HandBlock) => !needsPush && !isNote;

const GUIDES: Record<SetupSteps["provider"], { label: string; href: string }> =
	{
		github: { label: "GitHub Actions", href: "/docs/guides/github-actions/" },
		gitlab: { label: "GitLab CI/CD", href: "/docs/guides/gitlab-ci-cd/" },
		other: {
			label: "Track benchmarks in CI",
			href: "/docs/guides/track-benchmarks/",
		},
	};
