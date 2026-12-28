import "../page.css";
import { render } from "solid-js/web";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { readReader } from "../../reader";
import CodePage from "./CodePage";
import { REQUEST, SESSION, authorizationOf, optionsOf } from "./testing";

let dispose: (() => void) | undefined;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
	localStorage.clear();
	vi.restoreAllMocks();
});

const REQUESTED = `/api/v0/oauth/authorizations/${REQUEST}`;
const SESSION_PATH = "/api/v0/auth/session";

/** The code page of a request that waits, over an API whose session answers as `status` says. */
const open = (status: () => number) => {
	const answers: Record<string, unknown> = {
		[SESSION_PATH]: SESSION,
		[REQUESTED]: authorizationOf(),
		[`${REQUESTED}/setup`]: optionsOf(),
	};
	vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
		const path = String(input);
		return new Response(JSON.stringify(answers[path] ?? {}), {
			status: path === SESSION_PATH ? status() : 200,
		});
	});
	const root = document.createElement("main");
	document.body.append(root);
	dispose = render(() => <CodePage uuid={REQUEST} code={undefined} />, root);
};
/** The browser brings the page back that it kept, which then loads again. */
const comeBack = () =>
	dispatchEvent(new PageTransitionEvent("pageshow", { persisted: true }));

// Kills a person who is signed in and is asked to sign in, and whose choice is
// lost, because one read of the session failed.
// Kills a session that ended and whose reader the browser still names.
test("a session that did not load again leaves the choice, and one that ended does not", async () => {
	const { uuid, slug, name } = SESSION.user;
	localStorage.setItem("BENCHER_READER", JSON.stringify({ uuid, slug, name }));
	let status = 200;
	open(() => status);
	const choice = page.getByRole("radio", { name: "Private", exact: true });
	await choice.click();
	status = 500;
	comeBack();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("Bencher could not be reached. Try again.");
	await expect.element(choice).toBeChecked();
	expect(readReader(localStorage)?.slug).toBe(slug);

	status = 401;
	await page.getByRole("button", { name: "Try again" }).click();
	await expect
		.element(page.getByRole("heading", { name: "Sign in to approve" }))
		.toBeVisible();
	expect(readReader(localStorage)).toBeUndefined();
});
