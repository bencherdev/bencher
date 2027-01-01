import { describe, expect, test } from "vitest";
import type {
	JsonConsoleOrganization,
	JsonConsoleUserProject,
} from "../../../types/bencher";
import { consoleDestination } from "./destination";

const org = (slug: string): JsonConsoleOrganization => ({
	uuid: `${slug}-uuid`,
	name: slug,
	slug,
});

const project = (
	slug: string,
	organization: JsonConsoleOrganization,
	bmf_version: number,
	last_report?: number,
): JsonConsoleUserProject => ({
	uuid: `${slug}-uuid`,
	name: slug,
	slug,
	organization: organization.uuid,
	bmf_version,
	...(last_report === undefined ? {} : { last_report }),
	active_alerts: 0,
});

const acme = org("acme");
const other = org("other");

describe("consoleDestination", () => {
	// Kills picking the first or the last project instead of the newest report,
	// and a version 0 project passed over or sent anywhere but the console.
	test("lands on the project with the newest report at either version", () => {
		const reader = {
			organizations: [acme],
			projects: [
				project("older", acme, 1, 1_000),
				project("newest", acme, 0, 3_000),
				project("unrun", acme, 1),
				project("old", acme, 1, 2_000),
			],
		};
		expect(consoleDestination(reader, undefined, false)).toEqual({
			kind: "project",
			path: "/console/projects/newest/",
		});
	});

	// Kills a reader whose projects never ran sent to an organization's page,
	// or a cached organization taking precedence over a project.
	test("lands on a project that never ran too", () => {
		const reader = {
			organizations: [acme, other],
			projects: [project("unrun", acme, 0)],
		};
		expect(consoleDestination(reader, "cached", false)).toEqual({
			kind: "project",
			path: "/console/projects/unrun/",
		});
	});

	// Kills a reader with no project sent to an organization, one that the
	// browser remembers among them, or to a list of them.
	test("sets up a reader with no project, in any number of organizations", () => {
		for (const organizations of [[], [acme], [acme, other]]) {
			for (const cached of [undefined, "cached"]) {
				expect(
					consoleDestination({ organizations, projects: [] }, cached, false),
				).toEqual({ kind: "setup" });
			}
		}
	});

	// Kills a plan with no organization to buy it for, which has no billing.
	test("sets up a reader with a plan and no organization", () => {
		expect(
			consoleDestination({ organizations: [], projects: [] }, "cached", true),
		).toEqual({ kind: "setup" });
	});

	// Kills an account with no project whose plan is dropped on the way.
	test("a plan goes to the organization before any setup", () => {
		expect(
			consoleDestination(
				{ organizations: [acme], projects: [] },
				undefined,
				true,
			),
		).toEqual({ kind: "organization", slug: "acme" });
	});

	// Kills dropping a plan the reader came to buy, or the organization it is for.
	test("sends a reader with a plan to an organization", () => {
		const run = {
			organizations: [acme],
			projects: [project("next", acme, 1, 1_000)],
		};
		expect(consoleDestination(run, undefined, true)).toEqual({
			kind: "organization",
			slug: "acme",
		});
		expect(consoleDestination(run, "cached", true)).toEqual({
			kind: "organization",
			slug: "cached",
		});
		expect(
			consoleDestination(
				{ organizations: [acme, other], projects: run.projects },
				undefined,
				true,
			),
		).toEqual({ kind: "organizations" });
	});
});
