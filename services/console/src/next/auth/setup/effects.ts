import type {
	JsonConsoleProject,
	JsonConsoleUser,
	JsonOAuthAuthorization,
	JsonOAuthDecision,
	JsonOAuthRedirect,
	JsonOrganization,
	JsonProjectCi,
	JsonProjectSetup,
	JsonSession,
	JsonSetupCheckout,
	JsonSetupOptions,
} from "../../../types/bencher";
import type { Api } from "../../api";
import { askInSession } from "../../reader";
import type { Facts } from "./choice";

/** An answer of the API with the server's time, or its refusal, with no status when none came. */
export type Reply<T> = { ok: true; data: T; at: number } | Refused;
export interface Refused {
	ok: false;
	status?: number;
	code?: string | undefined;
	message?: string | undefined;
}

/** What the setup's pages ask, so a test can stand in for the API and the browser. */
export interface SetupEffects {
	view: () => Promise<Reply<JsonOAuthAuthorization>>;
	/** The reader this browser is signed in as, if any. It fails when nobody can say. */
	session: () => Promise<JsonSession | undefined>;
	/** What the setup can be for. */
	options: () => Promise<Reply<JsonSetupOptions>>;
	decide: (decision: JsonOAuthDecision) => Promise<Reply<JsonOAuthRedirect>>;
	/** A new code for the choice that was approved. */
	code: () => Promise<Reply<JsonOAuthRedirect>>;
	/** Record the plan that a checkout paid for, or say why it was not. */
	record: (checkout: JsonSetupCheckout) => Promise<string | undefined>;
	/** Every project of the person's organizations. */
	projects: (user: string) => Promise<Reply<JsonConsoleUser>>;
	/** What the setup's options leave out of a project that the checkout does not lead to. */
	facts: (project: string) => Promise<Reply<Facts>>;
	organization: (uuid: string) => Promise<Reply<JsonOrganization>>;
	/** End the session, forgetting the reader, for Use a different account. */
	signOut: () => Promise<void>;
	/** Ask the reader to sign in again, and whether they did. */
	signInAgain: () => Promise<boolean>;
	leave: (to: string) => void;
	/** Leave for a page that Back does not come back from to here. */
	replace: (to: string) => void;
	copy: (text: string) => Promise<void>;
}

/** What the page that holds the setup already does. */
export type PageEffects = Pick<
	SetupEffects,
	"session" | "signOut" | "signInAgain"
>;

export const UNREACHABLE = "Bencher could not be reached. Try again.";
const NOT_FOUND = 404;

/** Ask the API through the relay, with the session's cookie where one is needed. */
export const setupEffects = (
	request: string,
	{ session, signOut, signInAgain }: PageEffects,
	fetch = globalThis.fetch.bind(globalThis),
): SetupEffects => {
	const ask = async <T>(
		method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE",
		path: string,
		body?: unknown,
		credentials: RequestCredentials = "same-origin",
	): Promise<Reply<T>> => {
		try {
			const send = () =>
				fetch(`/api${path}`, {
					method,
					credentials,
					// No cache and no referrer: a request's UUID is all it takes to deny it.
					cache: "no-store",
					referrerPolicy: "no-referrer",
					...(body === undefined
						? {}
						: {
								headers: { "Content-Type": "application/json" },
								body: JSON.stringify(body),
							}),
				});
			const response = await (credentials === "omit"
				? send()
				: askInSession(send));
			const text = await response.text();
			if (!response.ok) {
				if (response.status === 401) {
					// The page's own read of the session forgets a reader whose session ended.
					await session().catch(() => undefined);
				}
				return {
					ok: false,
					status: response.status,
					...refusalOf(text),
				};
			}
			const at = Date.parse(response.headers.get("Date") ?? "");
			return {
				ok: true,
				data: (text ? JSON.parse(text) : undefined) as T,
				at: Number.isNaN(at) ? Date.now() : at,
			};
		} catch {
			return { ok: false };
		}
	};
	const path = `/v0/oauth/authorizations/${request}`;
	return {
		view: () => ask("GET", path, undefined, "omit"),
		session,
		options: () => ask("GET", `${path}/setup`),
		decide: (decision) =>
			ask("POST", path, decision, decision.approve ? "same-origin" : "omit"),
		code: () => ask("POST", `${path}/code`),
		record: async ({ session: checkout, organization }) => {
			// As Billing records it, which loads only for a payment.
			const { recordCheckout } = await import("../../organization/checkout");
			let failure: string | undefined;
			await recordCheckout(
				{
					send: async <T>(
						method: Parameters<Api["send"]>[0],
						to: string,
						body?: unknown,
					) => {
						const reply = await ask<T>(method, to, body);
						if (reply.ok) {
							return { data: reply.data, headers: new Headers() };
						}
						throw reply;
					},
				},
				organization,
				`?${new URLSearchParams({ checkout })}`,
				async () => {},
				(enrollment) => {
					if (enrollment?.status === "failed") {
						failure = failureText(enrollment.error as Refused);
					}
				},
			);
			return failure;
		},
		projects: (user) => ask("GET", `/v0/console/users/${user}`),
		facts: async (project) => {
			const [found, ci, setup] = await Promise.all([
				ask<JsonConsoleProject>("GET", `/v0/console/projects/${project}`),
				ask<JsonProjectCi>("GET", `/v0/projects/${project}/ci`),
				ask<JsonProjectSetup>("GET", `/v0/projects/${project}/setup`),
			]);
			if (!found.ok) {
				return found;
			}
			if (!ci.ok) {
				return ci;
			}
			// A project that no setup made has none.
			if (!setup.ok && setup.status !== NOT_FOUND) {
				return setup;
			}
			const { at, data } = ci;
			const { access } = data;
			// An access that no job used ends by its expiration alone.
			const isLive =
				access !== undefined &&
				access.ended === undefined &&
				(access.expiration === undefined || Date.parse(access.expiration) > at);
			const holder = isLive ? access.url : found.data.github_repository_url;
			return {
				ok: true,
				at,
				data: {
					visibility: found.data.project.visibility,
					holder,
					repository: holder ?? (setup.ok ? setup.data.repository : undefined),
				},
			};
		},
		organization: (uuid) => ask("GET", `/v0/organizations/${uuid}`),
		signOut,
		signInAgain,
		// Not `replace`: Back from a CLI that has stopped comes back here, to its code.
		leave: (to) => location.assign(to),
		replace: (to) => location.replace(to),
		copy: (text) => navigator.clipboard.writeText(text),
	};
};

/** What the API said of a refusal, or that it did not answer. */
export const failureText = (reply: Reply<unknown>) =>
	(reply.ok ? undefined : reply.message) || UNREACHABLE;

/**
 * An error's code and message, without the line that names the code's page. The
 * console's own reader of it (`apiMessage.ts`) would leave the console's chunk
 * for a file of its own, if this page imported it too.
 */
const refusalOf = (text: string) => {
	const said = (value: unknown) =>
		typeof value === "string" ? value : undefined;
	try {
		const { error_code, message } = JSON.parse(text);
		return {
			code: said(error_code),
			message: said(message)?.replace(/\nDocs: https:\S+$/, ""),
		};
	} catch {
		return {};
	}
};
