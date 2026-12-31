import { describe, expect, test } from "vitest";
import { cloudStore } from "./store";

const TOKEN = "s3cret";

/** Workers KV, whose namespaces hold a document each. */
const workersKv = (
	documents: Record<string, string | undefined>,
	refuse?: { method: string; path: RegExp; status: number },
) => {
	const wrote: { path: string; body: unknown }[] = [];
	const answer = async (input: RequestInfo | URL, init?: RequestInit) => {
		const { hostname, pathname } = new URL(String(input));
		const method = init?.method ?? "GET";
		expect(hostname).toBe("api.cloudflare.com");
		expect(new Headers(init?.headers).get("authorization")).toBe(
			`Bearer ${TOKEN}`,
		);
		if (refuse && method === refuse.method && refuse.path.test(pathname)) {
			return new Response("", { status: refuse.status });
		}
		const [, title, key] =
			/\/accounts\/acme\/storage\/kv\/namespaces(?:\/id-of-(.+)\/values\/(.+))?$/.exec(
				pathname,
			) ?? [];
		if (!title) {
			return Response.json({
				success: true,
				result: Object.keys(documents).map((title) => ({
					id: `id-of-${title}`,
					title,
				})),
			});
		}
		if (method === "PUT") {
			wrote.push({ path: `${title}/${key}`, body: init?.body });
			return Response.json({ success: true });
		}
		const text = documents[title];
		return new Response(text ?? "", { status: text === undefined ? 404 : 200 });
	};
	return {
		wrote,
		store: cloudStore({
			fetch: answer as typeof fetch,
			accountId: "acme",
			token: TOKEN,
		}),
	};
};

describe("the document in Workers KV", () => {
	// Kills a refresh that reads or writes another namespace's value.
	test("is read and written in the console's own namespace", async () => {
		const { store, wrote } = workersKv({
			sessions: "no",
			"console-explore": "last",
		});
		expect(await store.read()).toBe("last");
		await store.write("next");
		expect(wrote).toEqual([{ path: "console-explore/document", body: "next" }]);
	});

	// Kills a first refresh that fails since there is no document yet.
	test("is none before the first refresh", async () => {
		const { store } = workersKv({ "console-explore": undefined });
		expect(await store.read()).toBeUndefined();
	});

	// Kills a namespace that is missing, or a refusal, taken for an empty one, a
	// write that fails silently, and a reason that says nothing or says the token.
	test("a namespace or a permission that is missing is an error", async () => {
		await expect(workersKv({}).store.read()).rejects.toThrow(
			"no namespace console-explore",
		);
		for (const path of [/namespaces$/, /values/]) {
			await expect(
				workersKv(
					{ "console-explore": "last" },
					{ method: "GET", path, status: 403 },
				).store.read(),
			).rejects.toThrow(/^Workers KV answered 403$/);
		}
		await expect(
			workersKv(
				{ "console-explore": "last" },
				{ method: "PUT", path: /values/, status: 429 },
			).store.write("next"),
		).rejects.toThrow(/^Workers KV answered 429$/);
	});
});
