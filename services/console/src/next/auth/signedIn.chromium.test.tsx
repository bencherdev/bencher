import "./page.css";
import { afterEach, expect, test, vi } from "vitest";
import { page } from "vitest/browser";
import { type JsonInvitation, OrganizationRole } from "../../types/bencher";
import { axeInBothThemes } from "../axe/scan";
import { press } from "./signedIn";

const SECRET = "A".repeat(43);
const FOR_ANOTHER: JsonInvitation = {
	email: "grace@nowhere.example",
	organization: { name: "Pompeii LLC", slug: "pompeii-llc" },
	role: OrganizationRole.Leader,
	expiration: "2999-11-05T12:00:00Z",
	for_you: false,
};

afterEach(() => {
	document.body.replaceChildren();
	vi.unstubAllGlobals();
});

// Kills an invitation the reader cannot join, for another address or refused,
// whose page fails axe in either theme.
for (const [state, status, answer, heading] of [
	[
		"an invitation for another address",
		200,
		FOR_ANOTHER,
		`This invite is for ${FOR_ANOTHER.email}`,
	],
	[
		"a refused invitation",
		400,
		{ error_code: "invalid_invite" },
		"This invite is not valid",
	],
] as const) {
	test(`${state} passes axe in both themes`, async () => {
		vi.stubGlobal(
			"fetch",
			vi.fn(async () => new Response(JSON.stringify(answer), { status })),
		);
		await axeInBothThemes(async () => {
			const root = document.createElement("div");
			root.className = "console";
			document.body.append(root);
			await press(root, {
				secret: SECRET,
				claim: undefined,
				signedOut: () => {},
			});
			await expect
				.element(page.getByRole("heading", { level: 1, name: heading }))
				.toBeVisible();
			return () => root.remove();
		});
	});
}
