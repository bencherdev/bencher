import type { JsonConsoleProject } from "../../types/bencher";
import type { Api, Method } from "../api";
import type { ProjectSteps, SetupSteps } from "./query";

/** The server's time in each answer. */
export const NOW = "2026-12-28T12:00:00Z";

/** The answer for a setup that somebody has approved, and that waits for its baseline. */
export const setupOf = (): SetupSteps => ({
	now: NOW,
	repository: "https://github.com/acme/widgets",
	provider: "github",
	server_github: true,
	default_branch: "main",
	device: "ada-mac",
	last_request: NOW,
	quiet: false,
	ci: { access: "granted", proven: true, job: "detach" },
	steps: [
		{ step: "approved", state: "done", time: NOW },
		{ step: "repository_linked", state: "person", reason: "not_linked" },
		{ step: "baseline", state: "active", time: NOW },
		{ step: "pull_request", state: "todo" },
		{ step: "checked", state: "todo" },
	],
});

export const WIDGETS: JsonConsoleProject = {
	project: {
		uuid: "00000000-0000-4000-8000-0000000000f1",
		organization: "00000000-0000-4000-8000-00000000000a",
		name: "widgets",
		slug: "widgets",
		visibility: "public" as JsonConsoleProject["project"]["visibility"],
		bmf_version: 1,
		created: NOW,
		modified: NOW,
	},
	organization: {
		uuid: "00000000-0000-4000-8000-00000000000a",
		name: "Acme",
		slug: "acme",
	},
	permissions: {
		view: true,
		create: true,
		edit: true,
		delete: true,
		manage: true,
	},
	member: true,
	active_alerts: 0,
	active_changepoints: 0,
	plots: 0,
	setup_open: true,
};

/** The project as a reader sees who may only view it, with a role in it or with none. */
export const viewed = (member: boolean): JsonConsoleProject => ({
	...WIDGETS,
	permissions: {
		view: true,
		create: false,
		edit: false,
		delete: false,
		manage: false,
	},
	member,
	setup_open: member,
});

interface Sent {
	method: Method;
	path: string;
	body: unknown;
}

/** An API whose reads and changes a test answers by their path; any other one never comes. */
export const apiOf = ({
	reads = {},
	changes = {},
}: {
	reads?: Record<string, () => unknown>;
	changes?: Record<string, (body: unknown) => unknown>;
}) => {
	const asked: string[] = [];
	const sent: Sent[] = [];
	const answer = async <T>(data: unknown) => ({
		data: (await data) as T,
		headers: new Headers(),
	});
	const api: Api = {
		get: <T>(path: string) => {
			asked.push(path);
			const read = reads[path] ?? reads[path.split("?")[0] ?? ""];
			return read
				? (async () => answer<T>(read()))()
				: new Promise<never>(() => {});
		},
		send: async <T>(method: Method, path: string, body?: unknown) => {
			sent.push({ method, path, body });
			const change = changes[`${method} ${path}`];
			return change ? answer<T>(change(body)) : new Promise<never>(() => {});
		},
	};
	return { api, asked, sent };
};

export const STEPS = "/v0/projects/widgets/setup/steps";
export const PROJECT = "/v0/console/projects/widgets";
export const stepsOf = (setup?: SetupSteps): ProjectSteps =>
	setup ? { setup } : {};

export const READER = {
	uuid: "00000000-0000-4000-8000-00000000000b",
	slug: "ada-park",
	name: "Ada Park",
};
