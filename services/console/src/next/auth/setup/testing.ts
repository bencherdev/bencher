import { type Mock, vi } from "vitest";
import {
	type JsonConsoleUser,
	type JsonOAuthAuthorization,
	type JsonOAuthRedirect,
	type JsonOAuthSetup,
	type JsonSession,
	type JsonSetupOptions,
	type JsonSetupOrganization,
	type JsonSetupProject,
	type JsonSetupProposal,
	type JsonSetupRepository,
	OAuthScope,
	OAuthSetupState,
	PlanLevel,
	RepositoryVisibility,
	SessionMethod,
	SetupCiAccess,
	SetupCiJob,
	SetupMatch,
	SetupPrivate,
	Visibility,
} from "../../../types/bencher";
import type { Reply, SetupEffects } from "./effects";

export const REQUEST = "6f0c1c1e-3f0a-4a53-9d0c-0d7a3f1f2b10";
export const ACME = "00000000-0000-4000-8000-00000000000a";
export const ADA = "00000000-0000-4000-8000-00000000000b";
export const WIDGETS = "00000000-0000-4000-8000-0000000000f1";
export const GATEWAY = "00000000-0000-4000-8000-0000000000f2";
export const PARSER = "00000000-0000-4000-8000-0000000000f3";
export const SITE = "00000000-0000-4000-8000-0000000000f4";

/** The options of a test, which can say that a field is absent. */
type Loose<T> = { [Key in keyof T]?: T[Key] | undefined };

export const REPOSITORY = "https://github.com/acme/widgets";
/** Codes as the API makes them, with letters that no real one would have. */
export const CODE = `bencher_code_${"Example".repeat(4)}00`;
export const NEXT_CODE = `bencher_code_${"Another".repeat(4)}11`;
const CALLBACK = "http://127.0.0.1:53682/callback";
export const STRIPE = "https://checkout.stripe.example/c/pay/cs_test_1";

/** Where the API sends the browser with `code`: to the CLI, or to the code page. */
export const toCli = (code = CODE) =>
	`${CALLBACK}?code=${code}&state=s7a7e&iss=https%3A%2F%2Fapi.bencher.dev`;
export const toCodePage = (code = CODE) =>
	`${location.origin}/auth/cli?code=${code}&state=s7a7e`;

export const SESSION: JsonSession = {
	user: {
		uuid: ADA,
		name: "Ada Park",
		slug: "ada-park",
		email: "ada@acme.dev",
		admin: false,
		locked: false,
	},
	method: SessionMethod.Email,
	created: "2026-12-28T10:00:00Z",
	expiration: "2027-03-28T10:00:00Z",
};

export const PROPOSAL: JsonSetupProposal = {
	repositories: [{ repository: REPOSITORY, remotes: ["origin"] }],
	default_branch: "main",
	name: "widgets",
	workflow_projects: [],
	agent: "claude-code",
};

export const authorizationOf = (
	setup: Loose<JsonOAuthSetup> = {},
	device = "ada-mac",
): JsonOAuthAuthorization => ({
	uuid: REQUEST,
	client: { id: "bencher_cli", host: "", name: "Bencher CLI", verified: true },
	device,
	redirect: { host: "127.0.0.1", loopback: true },
	scopes: [OAuthScope.User],
	expiration: "2026-12-28T12:30:00Z",
	setup: {
		proposal: PROPOSAL,
		state: OAuthSetupState.Pending,
		...setup,
	} as JsonOAuthSetup,
});

export const repositoryOf = (
	repository: Partial<JsonSetupRepository> = {},
): JsonSetupRepository => ({
	repository: REPOSITORY,
	remotes: ["origin"],
	github: true,
	visibility: RepositoryVisibility.Public,
	ci: true,
	...repository,
});

export const FREE_ACME: JsonSetupOrganization = {
	uuid: ACME,
	name: "Acme",
	slug: "acme",
	create: true,
	plan: PlanLevel.Free,
	private: SetupPrivate.Upgrade,
	trial: true,
};
export const PRO_ACME: JsonSetupOrganization = {
	...FREE_ACME,
	plan: PlanLevel.Pro,
	private: SetupPrivate.Available,
	trial: false,
};
/** Acme on a server that sells no plans. */
export const hostedAcme = (privacy: SetupPrivate): JsonSetupOrganization => {
	const { plan: _, ...acme } = FREE_ACME;
	return { ...acme, private: privacy };
};
export const FREE_ADA: JsonSetupOrganization = {
	...FREE_ACME,
	uuid: ADA,
	name: "Ada Park",
	slug: "ada-park",
};

export const projectOf = (
	project: Loose<JsonSetupProject> = {},
): JsonSetupProject =>
	({
		uuid: WIDGETS,
		name: "widgets",
		slug: "widgets",
		organization: ACME,
		visibility: Visibility.Public,
		repository: REPOSITORY,
		matched: SetupMatch.Repository,
		ci: {
			access: SetupCiAccess.Granted,
			proven: false,
			job: SetupCiJob.Detach,
		},
		ci_repositories: [REPOSITORY],
		...project,
	}) as JsonSetupProject;

/** The options of a public repository with no project yet: a new public one in Acme, on Free. */
export const optionsOf = (
	options: Partial<JsonSetupOptions> = {},
): JsonSetupOptions => ({
	repositories: [repositoryOf()],
	organizations: [FREE_ACME],
	projects: [],
	no_access: [],
	new_name: "widgets",
	selected: {
		repository: REPOSITORY,
		organization: ACME,
		name: "widgets",
		visibility: Visibility.Public,
		pro: false,
	},
	plans: true,
	...options,
});

/** The same for a private repository, which needs Pro. */
export const privateOptions = (
	options: Partial<JsonSetupOptions> = {},
): JsonSetupOptions =>
	optionsOf({
		repositories: [repositoryOf({ visibility: RepositoryVisibility.Private })],
		selected: {
			repository: REPOSITORY,
			organization: ACME,
			name: "widgets",
			visibility: Visibility.Private,
			pro: true,
		},
		...options,
	});

export const HELD = { repository: REPOSITORY };

const PROJECTS: JsonConsoleUser = {
	uuid: ADA,
	name: "Ada Park",
	slug: "ada-park",
	organizations: [{ uuid: ACME, name: "Acme", slug: "acme" }],
	projects: [],
};
/** The person has a project that the checkout does not lead to. */
export const WITH_SITE: JsonConsoleUser = {
	...PROJECTS,
	projects: [
		{
			uuid: SITE,
			name: "site",
			slug: "site",
			organization: ACME,
			bmf_version: 1,
			active_alerts: 0,
			active_changepoints: 0,
		},
	],
};

/** The time that every answer of these tests has, a little before each end. */
export const NOW = Date.parse("2026-12-28T12:00:00Z");
/** 4 minutes and 48 seconds later. */
export const CODE_END = "2026-12-28T12:04:48Z";

export const ok = <T>(data: T): Reply<T> => ({ ok: true, data, at: NOW });
export const refused = (
	status: number,
	code: string,
	message = "The API's message",
): Reply<never> => ({ ok: false, status, code, message });

type Faked = { [Name in keyof SetupEffects]: Mock<SetupEffects[Name]> };

/** Effects that answer as a signed-in person's pending request does, unless told otherwise. */
export const effectsOf = (overrides: Partial<SetupEffects> = {}) => {
	const effects: SetupEffects = {
		view: async () => ok(authorizationOf()),
		session: async () => SESSION,
		options: async () => ok(optionsOf()),
		decide: async () => ok<JsonOAuthRedirect>({ url: toCli(), promise: 1 }),
		code: async () => ok<JsonOAuthRedirect>({ url: toCli(), promise: 1 }),
		record: async () => undefined,
		projects: async () => ok(PROJECTS),
		facts: async () =>
			ok({
				visibility: Visibility.Public,
				holder: undefined,
				repository: undefined,
			}),
		organization: async () => refused(404, "organization_not_found"),
		signOut: async () => {},
		signInAgain: async () => true,
		leave: () => {},
		replace: () => {},
		copy: async () => {},
		...overrides,
	};
	return Object.fromEntries(
		Object.entries(effects).map(([name, effect]) => [
			name,
			vi.fn(effect as (...args: unknown[]) => unknown),
		]),
	) as unknown as Faked;
};
