import { expect, test, vi } from "vitest";
import { createApi } from "../api";
import type { JsonCiAccess } from "../../types/bencher";
import { giveAccess, linkRepository } from "./link";

const NAME = "acme/widgets";
const LINK = "/api/v0/projects/widgets/github";
const CI = "/api/v0/projects/widgets/ci";

/** The console's own API over a relay that refuses an old sign-in until the person signs in again. */
const relay = (signsIn: boolean) => {
	const sent: string[] = [];
	let fresh = false;
	const signInAgain = vi.fn(async () => {
		sent.push("Sign in again");
		fresh = signsIn;
		return signsIn;
	});
	const api = createApi({
		onUnauthorized: () => {},
		signInAgain,
		fetch: (async (url: string, init: RequestInit) => {
			sent.push(`${init.method ?? "GET"} ${url}`);
			return init.method && !fresh
				? new Response('{"error_code":"fresh_sign_in"}', { status: 403 })
				: new Response("{}");
		}) as typeof fetch,
	});
	return { api, sent, signInAgain };
};

// Kills a dialog that comes after a change, or twice in one press, and a press
// that does not go on after it.
test("an old sign-in signs in again before any change, once for the press", async () => {
	const { api, sent } = relay(true);
	await linkRepository(api, "widgets", { full_name: NAME, grant: "grant" });
	expect(sent).toEqual([
		`PUT ${LINK}`,
		"Sign in again",
		`PUT ${LINK}`,
		`GET ${CI}`,
		`PUT ${CI}`,
	]);
});

test("a sign-in not done again changes nothing", async () => {
	const { api, sent } = relay(false);
	await expect(
		linkRepository(api, "widgets", { full_name: NAME, grant: "grant" }),
	).rejects.toThrow("fresh_sign_in");
	expect(sent).toEqual([`PUT ${LINK}`, "Sign in again"]);
});

// Kills a repository with a new name whose jobs are all refused, because the
// access that they have takes none of them; and an access that works replaced
// for its name alone.
test("an access under another name is replaced only while nothing has shown it", async () => {
	const live = {
		repository: "acme/gadgets",
		expiration: "2099-01-01T00:00:00Z",
	};
	const { proven, last_used } = {
		proven: "2026-12-28T10:00:00Z",
		last_used: "2026-12-28T10:00:00Z",
	};
	for (const [access, isAsked] of [
		[live, true],
		[{ ...live, proven }, false],
		[{ ...live, last_used }, false],
		[{ ...live, repository: NAME }, false],
	] as [Partial<JsonCiAccess>, boolean][]) {
		const sent: unknown[] = [];
		await giveAccess(
			{
				get: async <T>() => ({
					data: { access } as T,
					headers: new Headers(),
				}),
				send: async <T>(_method: string, path: string, body?: unknown) => {
					sent.push([path, body]);
					return { data: undefined as T, headers: new Headers() };
				},
			},
			"widgets",
			NAME,
		);
		expect(sent, JSON.stringify(access)).toEqual(
			isAsked ? [["/v0/projects/widgets/ci", { repository: NAME }]] : [],
		);
	}
});
