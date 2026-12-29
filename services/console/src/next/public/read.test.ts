import { afterEach, expect, test, vi } from "vitest";
import { Refusal, reads } from "./read";

afterEach(() => {
	vi.unstubAllGlobals();
});

const answering = (answer: () => Response) => {
	const asked: { url: string; credentials: RequestCredentials | undefined }[] =
		[];
	vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
		asked.push({ url: input, credentials: init?.credentials });
		return answer();
	});
	return asked;
};

// Kills a public read sent anywhere but the console's own relay, one that
// carries the session when it reads as no one, and one that leaves it behind
// when it reads as the reader.
test("reads through the console's own relay, as no one or as the reader", async () => {
	const asked = answering(() => new Response('{"name":"Hashbrown"}'));
	expect(await reads()("/v0/projects/hashbrown")).toEqual({
		name: "Hashbrown",
	});
	expect(await reads(true)("/v0/projects/hashbrown")).toEqual({
		name: "Hashbrown",
	});
	expect(asked).toEqual([
		{ url: "/api/v0/projects/hashbrown", credentials: "omit" },
		{ url: "/api/v0/projects/hashbrown", credentials: "same-origin" },
	]);
});

// A fresh sign-in, in another tab, gives the session a new cookie, and refuses a
// request on its way with the old one. Kills a read as the reader that ends
// there, and one as no one that goes again.
test("a read refused with a 401 goes again as the reader alone", async () => {
	for (const [asReader, sent] of [
		[true, 2],
		[false, 1],
	] as const) {
		const asked = answering(() =>
			asked.length > 1
				? new Response('{"name":"Hashbrown"}')
				: new Response("{}", { status: 401 }),
		);
		await reads(asReader)("/v0/auth/session").catch(() => undefined);
		expect(asked).toHaveLength(sent);
	}
});

// Kills a refusal whose body is left unread: the relay marks every answer
// `no-store`, so the browser holds its connection until the page goes.
test("a refused read drains its body", async () => {
	const answer = new Response('{"message":"Not Found"}', { status: 404 });
	answering(() => answer);
	const refused = await reads()("/v0/projects/private").catch(
		(error: unknown) => error,
	);
	expect(refused).toBeInstanceOf(Refusal);
	expect((refused as Refusal).status).toBe(404);
	expect(answer.bodyUsed).toBe(true);
});
