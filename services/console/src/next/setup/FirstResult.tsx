import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Skeleton from "@bencherdev/ui/Skeleton";
import { For, Match, Show, Switch } from "solid-js";
import type { JsonConsoleReport } from "../../types/bencher";
import type { Api } from "../api";
import { reportPath } from "../paths";
import { formatCount } from "../plot/count";
import { formatMeasure } from "../plot/format";
import { useQueryResult } from "../query";

const SHOWN = 3;
/** Enough lines for the first benchmarks, when each has several variants and metrics. */
const LINES = 64;

const resultQuery = (api: Api, project: string, report: string) => ({
	queryKey: ["console", "setup-result", project, report],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(
			await api.get<JsonConsoleReport>(
				`/v0/console/projects/${encodeURIComponent(project)}/reports/${report}?per_page=${LINES}`,
				signal,
			)
		).data,
	// The results of a report that is in never change.
	staleTime: Number.POSITIVE_INFINITY,
});

/** The first benchmarks of a report, each by its first line in the measure of the report's first one. */
const firstOf = ({ lines, benchmarks, measures }: JsonConsoleReport) => {
	const measure = lines[0]?.measure;
	const units = measures[measure ?? -1];
	const values = new Map<number, number>();
	for (const line of lines) {
		if (line.measure === measure && !values.has(line.benchmark)) {
			values.set(line.benchmark, line.value);
		}
	}
	return (
		units && {
			measure: units.name,
			rows: [...values].slice(0, SHOWN).map(([benchmark, value]) => ({
				name: benchmarks[benchmark]?.name ?? "",
				value: formatMeasure(value, units),
			})),
		}
	);
};

/** The baseline's first results, with the way to all of them. */
const FirstResult = (props: { api: Api; project: string; report: string }) => {
	const result = useQueryResult(() =>
		resultQuery(props.api, props.project, props.report),
	);
	return (
		<Switch fallback={<Skeleton size="card" />}>
			<Match when={result().data}>
				{(report) => (
					<>
						<Show when={firstOf(report())}>
							{(first) => (
								<div class="ui-table-scroll">
									<table class="ui-table" aria-label="First result">
										<thead>
											<tr>
												<th scope="col">Benchmark</th>
												<th scope="col" data-align="end">
													{first().measure}
												</th>
											</tr>
										</thead>
										<tbody>
											<For each={first().rows}>
												{({ name, value }) => (
													<tr>
														<td class="ui-table-name" title={name}>
															<b>{name}</b>
														</td>
														<td data-align="end">{value}</td>
													</tr>
												)}
											</For>
										</tbody>
									</table>
								</div>
							)}
						</Show>
						<div class="su-line">
							<a href={reportPath(props.project, props.report)}>
								{count(report().counts.benchmarks)} in this run
							</a>
						</div>
					</>
				)}
			</Match>
			<Match when={result().error}>
				<Banner status="error" role="alert" class="load-error">
					<span class="grow">The first result did not load</span>
					<Button size="sm" onClick={() => result().refetch()}>
						Retry
					</Button>
				</Banner>
			</Match>
		</Switch>
	);
};

export default FirstResult;

const count = (benchmarks: number) =>
	`${formatCount(benchmarks)} ${benchmarks === 1 ? "benchmark" : "benchmarks"}`;
