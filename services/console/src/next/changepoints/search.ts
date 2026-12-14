import type { JsonChangepointsFilter } from "../../types/bencher";

export type ChangepointsStatus =
	| "active"
	| "dismissed"
	| "silenced"
	| "withdrawn";

const STATUSES: readonly ChangepointsStatus[] = [
	"active",
	"dismissed",
	"silenced",
	"withdrawn",
];

export const FILTERS = ["branch", "testbed", "measure"] as const;
export type Filter = (typeof FILTERS)[number];

/** Every filter a link carries: the dimensions a menu picks, and the version a digest links to. */
const LINKED = [...FILTERS, "version"] as const;

/** What the Changepoints list shows, as its link carries it; filters are UUIDs, as the API takes them. */
export interface ChangepointsSearch {
	status: ChangepointsStatus;
	branch?: string;
	testbed?: string;
	measure?: string;
	version?: string;
}

const DEFAULT_STATUS: ChangepointsStatus = "active";

// A UUID, hyphenated or simple, as the API parses one.
const UUID =
	/^(?:[0-9a-f]{32}|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/i;

/** Read a link; anything hand edited that does not parse falls back to the default. */
export const decodeSearch = (params: URLSearchParams): ChangepointsSearch => {
	const search: ChangepointsSearch = {
		status:
			STATUSES.find((status) => status === params.get("status")) ??
			DEFAULT_STATUS,
	};
	for (const filter of LINKED) {
		const value = params.get(filter);
		if (value && UUID.test(value)) {
			search[filter] = value;
		}
	}
	return search;
};

/** The link's query, the default status left out and keys in a fixed order. */
export const encodeSearch = (search: ChangepointsSearch) => {
	const params = new URLSearchParams();
	if (search.status !== DEFAULT_STATUS) {
		params.set("status", search.status);
	}
	for (const filter of LINKED) {
		const value = search[filter];
		if (value) {
			params.set(filter, value);
		}
	}
	return params.toString();
};

/** The search with one filter set, or cleared when `value` is undefined. */
export const withFilter = (
	search: ChangepointsSearch,
	filter: Filter,
	value: string | undefined,
): ChangepointsSearch => {
	const next = { ...search };
	if (value === undefined) {
		delete next[filter];
	} else {
		next[filter] = value;
	}
	return next;
};

/** How many filters narrow the list; the status is not a filter. */
export const filterCount = (search: ChangepointsSearch) =>
	LINKED.filter((filter) => search[filter] !== undefined).length;

/** Where a batch starts in the list, and how many it holds. */
export interface Batch {
	offset: number;
	perPage: number;
}

/** The list endpoint's query for one batch. */
export const changepointsParams = (
	search: ChangepointsSearch,
	batch: Batch,
) => {
	const params = new URLSearchParams({ status: search.status });
	for (const filter of LINKED) {
		const value = search[filter];
		if (value) {
			params.set(filter, value);
		}
	}
	params.set("offset", String(batch.offset));
	params.set("per_page", String(batch.perPage));
	return params.toString();
};

/**
 * The active changepoints the list counts under these filters, whatever status
 * it shows, up to `read`, when the API read the list.
 */
export const dismissAllFilter = (
	search: ChangepointsSearch,
	read: number,
): JsonChangepointsFilter => {
	const filter: JsonChangepointsFilter = {
		status: "active" as NonNullable<JsonChangepointsFilter["status"]>,
	};
	for (const name of LINKED) {
		const value = search[name];
		if (value) {
			filter[name] = value;
		}
	}
	return { ...filter, end_time: read };
};
