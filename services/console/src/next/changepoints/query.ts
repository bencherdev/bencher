import type {
	JsonConsoleChangepointDetail,
	JsonConsoleChangepoints,
} from "../../types/bencher";
import type { Start } from "../alerts/batches";
import { type Api, ApiError } from "../api";
import { batchSize } from "../list/rows";
import { NARROW } from "../plot/narrow";
import {
	type ChangepointsSearch,
	changepointsParams,
	encodeSearch,
} from "./search";

/** The changepoints endpoint pages at most this many. */
const MAX_CHANGEPOINTS = 64;
/** The height a changepoint's row is drawn at, wide and narrow. */
const ROW_HEIGHT = { wide: 52, narrow: 72 } as const;

/** The size of every batch on this screen: what fills it, plus a margin. */
export const changepointsBatch = () =>
	Math.min(
		MAX_CHANGEPOINTS,
		batchSize(
			window.innerHeight,
			window.matchMedia(NARROW).matches ? ROW_HEIGHT.narrow : ROW_HEIGHT.wide,
		),
	);

export const changepointsPath = (slug: string) =>
	`/v0/console/projects/${encodeURIComponent(slug)}/changepoints`;

/**
 * One batch of a project's changepoints, the last confirmed first. Each batch
 * is its own query, so it revalidates, fails, and retries on its own.
 */
export const changepointsQuery = (
	api: Api,
	slug: string,
	search: ChangepointsSearch,
	batch: Start & { perPage: number },
) => ({
	queryKey: [
		"console",
		"changepoints",
		slug,
		encodeSearch(search),
		batch.perPage,
		batch.offset,
		batch.round,
	] as const,
	queryFn: async ({
		signal,
	}: {
		signal: AbortSignal;
	}): Promise<JsonConsoleChangepoints> => {
		try {
			return (
				await api.get<JsonConsoleChangepoints>(
					`${changepointsPath(slug)}?${changepointsParams(search, batch)}`,
					signal,
				)
			).data;
		} catch (error) {
			// A server without Bencher Plus has no changepoints to list.
			if (error instanceof ApiError && error.kind === "not_found") {
				return NONE;
			}
			throw error;
		}
	},
	// A new search keeps the rows on screen, marked busy, until its first batch answers.
	placeholderData: (
		previous: JsonConsoleChangepoints | undefined,
		query: { queryKey: readonly unknown[] } | undefined,
	) =>
		batch.offset === 0 && batch.round === 0 && query?.queryKey[2] === slug
			? previous
			: undefined,
});

const NONE: JsonConsoleChangepoints = {
	total: 0,
	counts: { active: 0, dismissed: 0, silenced: 0, withdrawn: 0 },
	read_time: 0,
	changepoints: [],
};

/** A changepoint, the steps it moved from and to, and its line, in the one request its page makes. */
export const changepointQuery = (
	api: Api,
	slug: string,
	changepoint: string,
) => ({
	queryKey: ["console", "changepoint", slug, changepoint] as const,
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		(
			await api.get<JsonConsoleChangepointDetail>(
				`${changepointsPath(slug)}/${encodeURIComponent(changepoint)}`,
				signal,
			)
		).data,
});
