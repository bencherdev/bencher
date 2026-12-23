import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import Heading from "@bencherdev/ui/Heading";
import Icon from "@bencherdev/ui/Icon";
import Skeleton from "@bencherdev/ui/Skeleton";
import Truncate, { tailOf } from "@bencherdev/ui/Truncate";
import {
	For,
	Index,
	type JSX,
	Match,
	Show,
	Switch,
	createMemo,
	createSignal,
} from "solid-js";
import type { JsonConsolePerf } from "../../types/bencher";
import Controls from "../explore/Controls";
import { plotData } from "../explore/data";
import { measuresLayout } from "../explore/layout";
import { publicGitHub } from "../commit";
import { parameterRows } from "../explore/parameters";
import PlotFrame from "../explore/PlotFrame";
import { TOO_LONG, drawable } from "../explore/request";
import Share, { type Copied } from "../explore/Share";
import { namedFormula } from "../explore/columns";
import { chipSummary, chipTail } from "../explore/summary";
import { projectPath } from "../paths";
import { onlyMeasure } from "../query/formula";
import { lineVisible, settleVisibility } from "../query/line";
import { type ExploreQuery, encodeQuery } from "../query/query";
import PublicBar from "../shell/PublicBar";
import { formatCount } from "../plot/count";
import Tag, { parameterTag } from "../tag";

export type PlotView = typeof import("../plot/Plot").default;

export interface PublicProps {
	slug: string;
	/** The project's name, or its slug until the project is read. */
	name: string;
	/** The project's URL, which links each hash to its commit when it names a GitHub repository. */
	url?: string | undefined;
	query: ExploreQuery;
	/** Sign in, carrying this page as the place to return to. */
	signIn: string;
	/**
	 * The plot; a project this reader cannot read; or, while a stored reader's
	 * access is checked, both: the page's head shows the one for its reader.
	 */
	view: "plot" | "locked" | "checking";
	answer?: JsonConsolePerf | undefined;
	/** A newer answer is on its way; the one drawn stays. */
	busy?: boolean | undefined;
	/** Why the last answer did not arrive. */
	refused?: string | undefined;
	plot?: PlotView | undefined;
	/** The project is public, so Share offers its embed. */
	embeddable?: boolean | undefined;
	copied?: Copied | undefined;
	onQuery?: (query: ExploreQuery) => void;
	onRetry?: () => void;
	onCopy?: (what: Copied) => void;
}

const SUMMARY = [
	["branches", "branches"],
	["testbeds", "testbeds"],
	["benchmarks", "benchmarks"],
	["sets", "parameters"],
	["measures", "measures"],
	["metrics", "metrics"],
] as const;

/** A project's plot for anyone who can read it, under the public bar; the page's head marks a stored reader before the first paint, and `pu-in` and `pu-out` show what is theirs. */
const Public = (props: PublicProps) => (
	<>
		<PublicBar current="explore" signIn={props.signIn} />
		<Switch>
			<Match when={props.view === "plot"}>
				<Plotted {...props} />
			</Match>
			<Match when={props.view === "locked"}>
				<Locked signIn={props.signIn} />
			</Match>
			<Match when={props.view === "checking"}>
				<div class="pu-out">
					<Locked signIn={props.signIn} />
				</div>
				<main class="page pu-in" aria-busy="true">
					<div class="pagehead">
						<Skeleton size="text" class="title-skel" />
					</div>
					<Skeleton size="card" />
				</main>
			</Match>
		</Switch>
	</>
);

export default Public;

const Plotted = (props: PublicProps) => {
	const [open, setOpen] = createSignal(false);
	const edit = (next: ExploreQuery) => props.onQuery?.(next);
	const data = createMemo(() => props.answer && plotData(props.answer));
	const drawn = createMemo(() => data()?.lines.map(({ id }) => id) ?? []);
	const settled = () => settleVisibility(props.query, drawn());
	const layout = () =>
		measuresLayout(props.query.measures.length, props.query.layout).layout;
	const reserve = createMemo(
		() => ({
			lines: props.query.only?.length ?? 1,
			measures: Math.max(1, props.query.measures.length),
		}),
		undefined,
		{ equals: (a, b) => a.lines === b.lines && a.measures === b.measures },
	);
	return (
		<main class="page pu">
			<div class="sethead">
				<div class="ph-title">
					<Heading level={1} size="xl">
						{props.name}
					</Heading>
				</div>
				<div class="ph-actions pu-in">
					<ButtonLink
						variant="primary"
						href={`${projectPath(props.slug, "explore")}${encodeQuery(props.query)}`}
					>
						Open in console
					</ButtonLink>
				</div>
			</div>
			<section class="ex-qp" aria-label="Query, read only">
				<div class="pu-qhead">
					<span class="eyebrow">Query</span>
					{/* The names arrive with the plot, and a pill that grew would push the rest along. */}
					<span class="pu-sum ui-parts">
						<Show when={!open()}>
							<Show
								when={
									!drawable(props.query) ||
									props.answer !== undefined ||
									props.refused !== undefined
								}
								fallback={<Skeleton size="text" class="pu-sumskel" />}
							>
								<For each={SUMMARY}>
									{([dimension, label]) => {
										const text = () =>
											chipSummary(props.query, dimension, props.answer);
										const keeps = () => chipTail(props.query, dimension);
										const tail = () => {
											const [head, rest] = tailOf(text());
											return keeps() && head !== "" ? rest : "";
										};
										return (
											<span class="pu-pill">
												<span class="pu-k">{label}</span>
												<span class="pu-held">
													<Truncate text={text()} tail={keeps()} />
													{/* Unseen, it holds the value at least as wide as its tail. */}
													<Show when={tail()}>
														{(held) => (
															<span class="pu-hold" aria-hidden="true">
																{held()}
															</span>
														)}
													</Show>
												</span>
											</span>
										);
									}}
								</For>
							</Show>
						</Show>
					</span>
					<Button
						size="sm"
						aria-expanded={open()}
						onClick={() => setOpen(!open())}
					>
						{open() ? "Hide query" : "Show query"}
						<Icon name="chevron-down" />
					</Button>
				</div>
				<Show when={open()}>
					<Boxes query={props.query} answer={props.answer} />
				</Show>
				<Controls
					query={props.query}
					total={undefined}
					now={Date.now}
					onQuery={edit}
					presetsOnly
				>
					<span class="spacer" />
					<Share
						embeddable={props.embeddable ?? false}
						hasPublicLink={false}
						copied={props.copied}
						onCopy={(what) => props.onCopy?.(what)}
					/>
				</Controls>
			</section>
			<Show
				when={drawable(props.query)}
				fallback={<p class="lede">No lines</p>}
			>
				<section class="ex-plot" aria-label="Plot" aria-busy={props.busy}>
					<Show when={props.refused}>
						{(text) => (
							<div class="ex-failed">
								<Banner status="error" role="alert" class="load-error">
									<span class="grow">{text()}</span>
									<Show when={text() !== TOO_LONG}>
										<Button
											size="lg"
											disabled={props.busy}
											onClick={() => props.onRetry?.()}
										>
											Retry
										</Button>
									</Show>
								</Banner>
							</div>
						)}
					</Show>
					<Show
						when={(props.answer !== undefined || !props.refused) && props.plot}
						fallback={
							<PlotFrame
								reserve={reserve()}
								layout={layout()}
								loading={!props.refused}
							/>
						}
					>
						{(View) => {
							const Loaded = View();
							return (
								<Loaded
									data={data()}
									hidden={drawn().filter((id) => !lineVisible(props.query, id))}
									focused={props.query.focus ?? null}
									onHiddenChange={(hide) => edit({ ...settled(), hide })}
									onFocusChange={(focus) => {
										const { focus: _focus, ...rest } = settled();
										edit(focus === null ? rest : { ...rest, focus });
									}}
									xAxis={props.query.xAxis}
									scale={props.query.yScale}
									points={props.query.points}
									layout={layout()}
									reserve={reserve()}
									github={publicGitHub(() => props.url)}
									note={
										props.answer?.window.clamped ? "Cut to 3 months" : undefined
									}
								/>
							);
						}}
					</Show>
				</section>
			</Show>
		</main>
	);
};

const NAMED = [
	["branches", "Branches"],
	["testbeds", "Testbeds"],
	["benchmarks", "Benchmarks"],
] as const;

/** The six boxes behind the plot, read only, named from what the plot drew. */
const Boxes = (props: {
	query: ExploreQuery;
	answer: JsonConsolePerf | undefined;
}) => {
	const named = (
		dimension: "branches" | "testbeds" | "benchmarks" | "measures",
	): Value[] => {
		const values =
			dimension === "branches" || dimension === "testbeds"
				? props.query[dimension].map(({ uuid }) => uuid)
				: props.query[dimension];
		const table: { uuid: string; name: string; units?: string }[] =
			props.answer?.[dimension] ?? [];
		return values.map((value): Value => {
			const uuid =
				typeof value === "string" ? value : onlyMeasure(value)?.measure;
			const entry = table.find((row) => row.uuid === uuid);
			if (typeof value === "string") {
				return {
					label: entry?.name ?? "not drawn in this window",
					detail: entry?.units,
				};
			}
			const { name, units, expression } = namedFormula(value, entry);
			return {
				label: name,
				detail: units,
				expression,
				...(value.name && { under: value.expression }),
			};
		});
	};
	const rows = createMemo(() =>
		parameterRows(
			props.query.sets,
			(props.answer?.variants ?? []).map(({ parameters }) => parameters),
		),
	);
	return (
		<div class="ex-editor">
			<For each={NAMED}>
				{([dimension, title]) => (
					<Box title={title}>
						<Values values={named(dimension)} />
					</Box>
				)}
			</For>
			<Box title="Parameters">
				<Index
					each={props.query.sets}
					fallback={<p class="ex-all">every variant</p>}
				>
					{(set, index) => (
						<div class="ex-set">
							<span class="ex-tags">
								<For
									each={Object.entries(set()).map(
										([key, value]) => parameterTag(key, value),
									)}
								>
									{(tag) => <Tag class="ex-tag" tag={tag} tail reveal />}
								</For>
							</span>
							<span class="ex-pc">
								{plural(rows()[index]?.variants ?? 0, "variant", "variants")}
							</span>
						</div>
					)}
				</Index>
			</Box>
			<Box title="Measures">
				<Values values={named("measures")} twoLine />
			</Box>
			<Box title="Metrics">
				<Show
					when={props.query.metrics.length > 0}
					fallback={<p class="ex-all">every metric</p>}
				>
					<Values values={props.query.metrics.map((label) => ({ label }))} />
				</Show>
			</Box>
		</div>
	);
};

interface Value {
	label: string;
	detail?: string | undefined;
	/** The label is a formula's expression. */
	expression?: boolean | undefined;
	/** A named formula's expression, under its units. */
	under?: string;
}

const Box = (props: { title: string; children: JSX.Element }) => (
	<fieldset class="ex-box" aria-label={props.title}>
		<div class="ex-eh">
			<span>{props.title}</span>
		</div>
		{props.children}
	</fieldset>
);

const Values = (props: { values: Value[]; twoLine?: boolean }) => (
	<For each={props.values}>
		{(value) => (
			<div class="ex-val" classList={{ "ex-val2": props.twoLine }}>
				<Truncate
					class={value.expression ? "pl-mono" : ""}
					text={value.label}
					tail={!value.expression}
					reveal
				/>
				<Show when={props.twoLine}>
					<span class="ex-k">{value.detail}</span>
				</Show>
				<Show when={value.under}>
					{(expression) => (
						<Truncate class="ex-k" text={expression()} reveal />
					)}
				</Show>
			</div>
		)}
	</For>
);

const plural = (count: number, one: string, many: string) =>
	`${formatCount(count)} ${count === 1 ? one : many}`;

/** The page a reader sees for a project they cannot read, which may not exist; a signed in reader is not asked to sign in. */
const Locked = (props: { signIn: string }) => (
	<main class="page pu-locked">
		<section class="pu-lockcard" aria-labelledby="pu-locked">
			<span class="pu-lock" aria-hidden="true">
				<Icon name="read-only" />
			</span>
			<Heading level={1} size="xl" id="pu-locked">
				Private or not found
			</Heading>
			<div class="btnrow pu-out">
				<ButtonLink variant="primary" href={props.signIn}>
					Sign in
				</ButtonLink>
				<ButtonLink href="/auth/signup">Sign up</ButtonLink>
			</div>
		</section>
	</main>
);
