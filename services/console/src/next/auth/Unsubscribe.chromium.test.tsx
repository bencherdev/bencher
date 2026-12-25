import "./page.css";
import { render } from "solid-js/web";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { axeInBothThemes } from "../axe/testing";
import Frame from "./Frame";
import type { Answer, RefusalCode } from "./request";
import Unsubscribe, { PROFILE, type UnsubscribeEffects } from "./Unsubscribe";

const TOKEN = "aaaa.bbbb.cccc";

const ok: Answer<null> = { ok: true, data: null };
const refused = (
	status: number | undefined,
	code?: RefusalCode,
): Answer<null> => ({
	ok: false,
	refused: { status, code, retryAfter: undefined, triesLeft: undefined },
});

const effects = (answer: Answer<null> = ok): UnsubscribeEffects => ({
	unsubscribe: vi.fn(async () => answer),
});

let dispose: (() => void) | undefined;
afterEach(() => {
	dispose?.();
	dispose = undefined;
	document.body.replaceChildren();
});

const mount = (
	fx: UnsubscribeEffects,
	{ token }: { token: string | undefined } = { token: TOKEN },
) => {
	const root = document.createElement("div");
	root.className = "console";
	document.body.append(root);
	dispose = render(
		() => (
			<Frame>
				<Unsubscribe token={token} effects={fx} />
			</Frame>
		),
		root,
	);
};

const heading = () => page.getByRole("heading", { level: 1 });
const press = () => page.getByRole("button", { name: "Unsubscribe" });
const openProfile = () => page.getByRole("link", { name: "Open Profile" });

// Kills a page that unsubscribes on load, or sends anything but the token,
// more than once, and a done state that offers the press again.
test("one press unsubscribes once and says so", async () => {
	const fx = effects();
	mount(fx);

	await expect.element(press()).toBeVisible();
	await expect.element(heading()).toHaveTextContent("Alert digest");
	expect(fx.unsubscribe).not.toHaveBeenCalled();
	expect(page.getByRole("alert").query()).toBeNull();

	await press().click();
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("Unsubscribed");
	expect(fx.unsubscribe).toHaveBeenCalledTimes(1);
	expect(fx.unsubscribe).toHaveBeenCalledWith(TOKEN);
	expect(press().query()).toBeNull();
	await expect.element(openProfile()).toHaveAttribute("href", PROFILE);
});

/** A token that holds `claims`, encoded as the API encodes them. */
const tokenOf = (claims: unknown) =>
	`aaaa.${btoa(JSON.stringify(claims))
		.replaceAll("+", "-")
		.replaceAll("/", "_")
		.replaceAll("=", "")}.cccc`;

// Kills a heading that names the other kind of email, one a token with no scope
// or a scope this page does not know leaves empty, a payload read as plain
// base64, and a page that a token it cannot read breaks.
test.each([
	[tokenOf({ scope: "usage_alert" }), "Usage alerts"],
	// Its payload holds both characters that base64url writes another way.
	[tokenOf({ iss: "~~~???", scope: "usage_alert" }), "Usage alerts"],
	[tokenOf({ scope: "digest" }), "Alert digest"],
	[tokenOf({ sub: "user-uuid" }), "Alert digest"],
	[tokenOf({ scope: "everything" }), "Alert digest"],
	[tokenOf(null), "Alert digest"],
	[TOKEN, "Alert digest"],
])("the token %s is headed %s", async (token, text) => {
	const fx = effects();
	mount(fx, { token });

	await expect.element(heading()).toHaveTextContent(text);
	await press().click();
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("Unsubscribed");
	await expect.element(heading()).toHaveTextContent(text);
	expect(fx.unsubscribe).toHaveBeenCalledExactlyOnceWith(token);
});

// Kills a press left live while its request is on the way.
test("the press holds while its request is on the way", async () => {
	const fx = effects();
	let settle: (answer: Answer<null>) => void = () => {};
	vi.mocked(fx.unsubscribe).mockImplementation(
		() =>
			new Promise((resolve) => {
				settle = resolve;
			}),
	);
	mount(fx);

	await press().click();
	await expect.element(press()).toBeDisabled();
	(press().element() as HTMLButtonElement).click();
	expect(fx.unsubscribe).toHaveBeenCalledTimes(1);
	settle(ok);
	await expect
		.element(page.getByRole("status"))
		.toHaveTextContent("Unsubscribed");
});

// Kills a refused token read as a failure to try again, and a missing or
// malformed token sent to the API.
test("a refused token, or none, says the link is not valid", async () => {
	const fx = effects(refused(400, "invalid_unsubscribe"));
	mount(fx);
	await press().click();
	await expect
		.element(page.getByRole("alert"))
		.toHaveTextContent("This link is not valid");
	expect(press().query()).toBeNull();
	await expect.element(openProfile()).toHaveAttribute("href", PROFILE);
	dispose?.();
	dispose = undefined;

	for (const token of [undefined, "", "nope", "a.b", "a.b.c.d", "a.b.c d"]) {
		const none = effects();
		mount(none, { token });
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("This link is not valid");
		expect(press().query()).toBeNull();
		expect(none.unsubscribe).not.toHaveBeenCalled();
		dispose?.();
		dispose = undefined;
	}
});

// Kills a request that failed, or was refused with another code, read as a bad
// link, and a page that offers no way to try again.
test("a press that fails can be tried again", async () => {
	for (const answer of [
		refused(undefined),
		refused(500),
		refused(429, "too_many_attempts"),
	]) {
		const fx = effects(answer);
		mount(fx);
		await press().click();
		await expect
			.element(page.getByRole("alert"))
			.toHaveTextContent("Not unsubscribed");
		await expect.element(press()).toBeEnabled();
		vi.mocked(fx.unsubscribe).mockResolvedValue(ok);
		await press().click();
		await expect
			.element(page.getByRole("status"))
			.toHaveTextContent("Unsubscribed");
		expect(fx.unsubscribe).toHaveBeenCalledTimes(2);
		dispose?.();
		dispose = undefined;
	}
});

// Kills a state of the page that fails axe in either theme.
test("each state passes axe in both themes", async () => {
	for (const answer of [
		undefined,
		ok,
		refused(400, "invalid_unsubscribe"),
		refused(500),
	]) {
		await axeInBothThemes(async () => {
			mount(effects(answer ?? ok));
			await expect.element(heading()).toBeVisible();
			if (answer) {
				await press().click();
				await expect
					.poll(
						() =>
							page.getByRole("alert").query() ??
							page.getByRole("status").query(),
					)
					.not.toBeNull();
			}
			return () => {
				dispose?.();
				dispose = undefined;
				document.body.replaceChildren();
			};
		});
	}
});
