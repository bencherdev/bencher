import type {
	AlertDigest,
	JsonFreshSignIn,
	JsonUser,
	UsageAlert,
} from "../../types/bencher";
import { type Api, ApiError } from "../api";
import { messageOf } from "../apiMessage";

/** How many legacy tokens the user has not revoked: the tokens list's total. */
export const legacyTokensQuery = (api: Api, user: string) => ({
	queryKey: ["account", "tokens", user],
	queryFn: async ({ signal }: { signal: AbortSignal }) => {
		const { headers } = await api.get<unknown>(
			`/v0/users/${encodeURIComponent(user)}/tokens?per_page=1`,
			signal,
		);
		return Number(headers.get("X-Total-Count")) || 0;
	},
});

/** The provider accounts linked to the reader, whose session the API reads. */
export const linkedAccountsQuery = (api: Api) => ({
	queryKey: ["account", "linked"],
	queryFn: async ({ signal }: { signal: AbortSignal }) =>
		// A server built without the providers answers none.
		(await api.get<Partial<JsonFreshSignIn>>("/v0/auth/fresh", signal)).data
			.linked ?? [],
});

export const legacyTokens = (count: number) =>
	count === 1 ? "1 legacy token" : `${count} legacy tokens`;

/** Profile's form as the reader has it. */
export interface Draft {
	name: string;
	slug: string;
	email: string;
	time_zone: string;
	digest: `${AlertDigest}`;
	digest_hour: number;
	usage_alert: `${UsageAlert}`;
}

/** The fields the reader types. */
export type Field = "name" | "slug" | "email";

export const draftOf = ({
	name,
	slug,
	email,
	time_zone,
	digest,
	digest_hour,
	usage_alert,
}: JsonUser): Draft => ({
	name,
	slug,
	email,
	time_zone: time_zone ?? "UTC",
	digest: digest ?? "daily",
	digest_hour: digest_hour ?? 0,
	usage_alert: usage_alert ?? "immediate",
});

/** What the reader changed, or nothing when the form matches the account. */
export const patchOf = (
	saved: Draft,
	draft: Draft,
): Partial<Draft> | undefined => {
	const typed: Draft = {
		...draft,
		name: draft.name.trim(),
		email: draft.email.trim(),
	};
	const changed = (Object.keys(typed) as (keyof Draft)[]).filter(
		(key) => typed[key] !== saved[key],
	);
	return changed.length > 0
		? (Object.fromEntries(
				changed.map((key) => [key, typed[key]]),
			) as Partial<Draft>)
		: undefined;
};

const SLUG = /^[a-z0-9]+(?:-[a-z0-9]+)*$/;

/** What the API would surely refuse in each field; it says why for the rest. */
export const problemsOf = (
	draft: Draft,
): Record<Field, string | undefined> => ({
	name: draft.name.trim() ? undefined : "Required",
	slug: SLUG.test(draft.slug)
		? undefined
		: "Lowercase letters, numbers, and single dashes",
	email: draft.email.trim() ? undefined : "Required",
});

const FAILED = "Bencher did not save the changes";

/** Why a save did not happen, in the API's words when it gave them. */
export const failureOf = (error: unknown, failed = FAILED) => {
	if (!(error instanceof ApiError) || error.status === undefined) {
		return failed;
	}
	return `${failed}: ${messageOf(error.message) || `the API answered ${error.status}`}`;
};
