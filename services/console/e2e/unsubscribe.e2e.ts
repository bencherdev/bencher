import { createHmac } from "node:crypto";
import type { APIRequestContext, Page } from "@playwright/test";
import { readUser } from "./api";
import { type Reader, RELAY, expect, seed, signedOut, test } from "./fixtures";
import { signUp } from "./session";

test.use({ storageState: signedOut });

const UNSUBSCRIBE = "/v0/auth/unsubscribe";

/**
 * An unsubscribe token for `user`, signed with `key` as the API signs one, for
 * the emails `scope` names, or with no scope.
 */
const unsubscribeToken = (
	user: string,
	{ key = seed.token_key, scope }: { key?: string; scope?: string } = {},
) => {
	const now = Math.floor(Date.now() / 1000);
	const part = (json: object) =>
		Buffer.from(JSON.stringify(json)).toString("base64url");
	const unsigned = `${part({ alg: "HS256", typ: "JWT" })}.${part({
		aud: "unsubscribe",
		exp: now + 60 * 60,
		iat: now,
		iss: seed.token_issuer,
		sub: user,
		scope,
	})}`;
	const signature = createHmac("sha256", key)
		.update(unsigned)
		.digest("base64url");
	return `${unsigned}.${signature}`;
};

const digestOf = async (request: APIRequestContext, reader: Reader) =>
	(await readUser(request, reader.user.uuid, reader.key)).digest;

/** Every request the page sends to the unsubscribe endpoint. */
const unsubscribes = (page: Page) => {
	const sent: string[] = [];
	page.on("request", (request) => {
		if (new URL(request.url()).pathname === `/api${UNSUBSCRIBE}`) {
			sent.push(request.url());
		}
	});
	return sent;
};

// Kills a page that unsubscribes on load, keeps the token in its address,
// sends it anywhere but the relay, or leaves the digest on after the press.
test("the link's press turns the digest off through the relay, and loading the page changes nothing", async ({
	page,
	request,
}) => {
	const reader = await signUp();
	expect(await digestOf(request, reader)).toBe("daily");
	const token = unsubscribeToken(reader.user.uuid);
	const sent = unsubscribes(page);

	await page.goto(`/auth/unsubscribe#token=${token}`);
	const press = page.getByRole("button", { name: "Unsubscribe" });
	await expect(press).toBeVisible();
	expect(new URL(page.url()).hash).toBe("");
	await page.reload();
	await expect(page.getByRole("alert")).toHaveText("This link is not valid");
	expect(sent).toEqual([]);
	expect(await digestOf(request, reader)).toBe("daily");

	await page.goto(`/auth/unsubscribe#token=${token}`);
	await page.getByRole("button", { name: "Unsubscribe" }).click();
	await expect(page.getByRole("status")).toHaveText("Unsubscribed");
	expect(sent).toEqual([
		`${RELAY}${UNSUBSCRIBE}?token=${encodeURIComponent(token)}`,
	]);
	expect(await digestOf(request, reader)).toBe("never");
});

// Kills a page that names the digest on a usage alert's link, and a press that
// turns the digest off with it.
test("a usage alert's link turns off usage alerts alone", async ({
	page,
	request,
}) => {
	const reader = await signUp();
	const token = unsubscribeToken(reader.user.uuid, { scope: "usage_alert" });

	await page.goto(`/auth/unsubscribe#token=${token}`);
	await expect(page.getByRole("heading", { level: 1 })).toHaveText(
		"Usage alerts",
	);
	await page.getByRole("button", { name: "Unsubscribe" }).click();
	await expect(page.getByRole("status")).toHaveText("Unsubscribed");
	const user = await readUser(request, reader.user.uuid, reader.key);
	expect([user.usage_alert, user.digest]).toEqual(["never", "daily"]);
});

// Kills a refused token read as done, or as a failure to try again.
test("a link the API refuses says so and changes nothing", async ({
	allowErrors,
	page,
	request,
}) => {
	allowErrors(/^400 POST \/api\/v0\/auth\/unsubscribe\?token=/);
	const reader = await signUp();
	const token = unsubscribeToken(reader.user.uuid, {
		key: "NOT_THE_APIS_KEY",
	});

	await page.goto(`/auth/unsubscribe#token=${token}`);
	await page.getByRole("button", { name: "Unsubscribe" }).click();
	await expect(page.getByRole("alert")).toHaveText("This link is not valid");
	await expect(page.getByRole("button", { name: "Unsubscribe" })).toHaveCount(
		0,
	);
	expect(await digestOf(request, reader)).toBe("daily");
});

// Kills a relay that drops a mail client's one-click form post, or its
// query, on the way to the API, and a console that refuses the post.
test("a mail client's one-click form post turns the digest off through the relay", async ({
	request,
}) => {
	const reader = await signUp();
	const token = unsubscribeToken(reader.user.uuid);

	const answer = await request.post(
		`${RELAY}${UNSUBSCRIBE}?token=${encodeURIComponent(token)}`,
		{ form: { "List-Unsubscribe": "One-Click" } },
	);
	expect(answer.status(), await answer.text()).toBe(200);
	expect(await digestOf(request, reader)).toBe("never");
});
