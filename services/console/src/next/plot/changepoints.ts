import type { JsonConsoleLineChangepoint } from "../../types/bencher";
import type { PlotChangepoint } from "./types";

// Plain strings, so a page that marks changepoints carries none of the API's enums.
const MARKED: Record<string, PlotChangepoint["status"]> = {
	active: "active",
	dismissed: "dismissed",
};

/** The changepoints a plot marks on a line: its active and dismissed ones. */
export const plotChangepoints = (
	changepoints: readonly JsonConsoleLineChangepoint[],
): PlotChangepoint[] =>
	changepoints.flatMap(({ uuid, version, mean_before, mean_after, status }) => {
		const marked = MARKED[status];
		return marked
			? [
					{
						uuid,
						version,
						before: mean_before,
						after: mean_after,
						status: marked,
					},
				]
			: [];
	});
