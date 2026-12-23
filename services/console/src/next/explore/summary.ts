import type { JsonConsolePerf } from "../../types/bencher";
import { onlyMeasure } from "../query/formula";
import type { ExploreQuery } from "../query/query";
import { formatCount } from "../plot/count";
import { parameterTag } from "../tag";
import { namedFormula } from "./columns";

type Dimension =
	| "branches"
	| "testbeds"
	| "benchmarks"
	| "sets"
	| "measures"
	| "metrics";

/** Whether a chip cut short keeps what follows the last `/` or `::`, which only a list with an expression does not. */
export const chipTail = (query: ExploreQuery, dimension: Dimension): boolean =>
	dimension !== "measures" ||
	query.measures.every(
		(column) =>
			typeof column === "string" ||
			column.name !== undefined ||
			onlyMeasure(column) !== undefined,
	);

/** What a narrow chip says of its box: the values by name once the plot has named them all. */
export const chipSummary = (
	query: ExploreQuery,
	dimension: Dimension,
	perf: JsonConsolePerf | undefined,
): string => {
	if (dimension === "sets") {
		const [only, ...rest] = query.sets;
		if (only === undefined) {
			return "every variant";
		}
		if (rest.length > 0) {
			return `${formatCount(query.sets.length)} sets`;
		}
		const tags = Object.entries(only).map(([name, value]) =>
			parameterTag(name, value),
		);
		return tags.join(" ");
	}
	if (dimension === "metrics") {
		return query.metrics.join(", ") || "every metric";
	}
	const values =
		dimension === "branches" || dimension === "testbeds"
			? query[dimension].map(({ uuid }) => uuid)
			: query[dimension];
	if (values.length === 0) {
		return "none";
	}
	const table: { uuid: string; name: string }[] = perf?.[dimension] ?? [];
	const named = (uuid: string | undefined) =>
		table.find((entry) => entry.uuid === uuid);
	const names = values.map((value) =>
		typeof value === "string"
			? named(value)?.name
			: namedFormula(value, named(onlyMeasure(value)?.measure)).name,
	);
	return names.every((name) => name !== undefined)
		? names.join(", ")
		: `${formatCount(values.length)} chosen`;
};
