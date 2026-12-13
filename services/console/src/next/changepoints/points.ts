import type { PlotPoints } from "../plot/types";

const POINTS = "points";

/** The changepoint page opens in Median, so only Reports rides in its URL. */
export const readPoints = (search: string): PlotPoints =>
	new URLSearchParams(search).get(POINTS) === "reports" ? "reports" : "median";

export const pointsSearch = (points: PlotPoints): string =>
	points === "reports" ? `?${POINTS}=reports` : "";
