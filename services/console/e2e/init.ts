import { randomUUID } from "node:crypto";
import type { APIRequestContext, Page } from "@playwright/test";
import { expect, seed } from "./fixtures";

/** The verifier that the CLI keeps, and the challenge that it sends. */
const VERIFIER = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
export const CHALLENGE = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
/** Where the CLI takes its code when nothing listens. */
export const CODE_PAGE = "/auth/cli";

/** Where a CLI with no browser of its own sends a person. */
export const cliUrl = (redirectUri = `${seed.console_url}${CODE_PAGE}`) =>
	`${seed.api_url}/oauth/authorize?${new URLSearchParams({
		response_type: "code",
		client_id: "bencher_cli",
		redirect_uri: redirectUri,
		code_challenge: CHALLENGE,
		code_challenge_method: "S256",
		state: randomUUID(),
		device: "ada-macbook",
	})}`;

/** Open the page of a setup, as `bencher init` asks for one, and choose a public project. */
export const setUp = async (page: Page, redirectUri: string) => {
	const setup = {
		repositories: [
			{ repository: "https://gitlab.com/acme/widgets", remotes: ["origin"] },
		],
		name: `widgets-${randomUUID().slice(0, 8)}`,
		workflow_projects: [],
	};
	await page.goto(
		`${cliUrl(redirectUri)}&${new URLSearchParams({ setup: JSON.stringify(setup) })}`,
	);
	const main = page.getByRole("main");
	await expect(page.getByRole("heading", { level: 1 })).toHaveText(
		"Set up Bencher",
	);
	await expect(main).toContainText("gitlab.com/acme/widgets");
	// The server reads no visibility of a repository on another host.
	await expect(main).toContainText("visibility unknown");
	await page.getByRole("radio", { name: "Public", exact: true }).check();
	return new URL(page.url()).searchParams.get("request") ?? "";
};

/** Use a setup's code, as the CLI does, which makes the project. */
export const redeem = async (request: APIRequestContext, code: string) => {
	const token = await request.post(`${seed.api_url}/oauth/token`, {
		form: {
			grant_type: "authorization_code",
			client_id: "bencher_cli",
			redirect_uri: `${seed.console_url}${CODE_PAGE}`,
			code,
			code_verifier: VERIFIER,
		},
	});
	expect(token.status()).toBe(200);
};

/** The code on the page that a person takes to their CLI. */
export const codeOn = async (page: Page) => {
	const main = page.getByRole("main");
	await expect(main).toContainText(/bencher_code_[A-Za-z0-9]{30}/);
	return (
		/bencher_code_[A-Za-z0-9]{30}/.exec(
			(await main.textContent()) ?? "",
		)?.[0] ?? ""
	);
};
