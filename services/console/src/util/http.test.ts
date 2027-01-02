import axios, { AxiosError } from "axios";
import { afterEach, describe, expect, test, vi } from "vitest";
import { apiUrl, getOptions } from "./http";

const { adapter } = axios.defaults;

afterEach(() => {
	Object.assign(axios.defaults, { adapter });
});

describe("httpGet", () => {
	// A fresh sign-in, in another tab, gives the session a new cookie, and
	// refuses a request on its way with the old one. Kills a classic page that
	// signs the reader out for it.
	test("a request refused with a 401 goes again", async () => {
		const statuses = [401, 200];
		const sent: unknown[] = [];
		axios.defaults.adapter = async (config) => {
			sent.push(config.url);
			const status = statuses.shift() ?? 500;
			const response = {
				status,
				statusText: "",
				headers: {},
				data: {},
				config,
			};
			if (status === 200) {
				return response;
			}
			throw new AxiosError("No", undefined, config, undefined, response);
		};
		// The page's client takes the adapter as it is made.
		vi.resetModules();
		const { httpGet } = await import("./http");
		expect((await httpGet("/v0/projects")).status).toBe(200);
		expect(sent).toEqual(["/api/v0/projects", "/api/v0/projects"]);
	});
});

describe("apiUrl", () => {
	// Kills a classic page that reads the API anywhere but the console's own relay.
	test("reads through the console's own relay", () => {
		expect(apiUrl("/v0/projects")).toBe("/api/v0/projects");
	});
});

describe("getOptions", () => {
	// Kills a classic page that sends a credential of its own: the session
	// cookie travels by itself.
	test("returns GET config with no Authorization", () => {
		const opts = getOptions("/v0/projects");
		expect(opts.method).toBe("GET");
		expect(opts.url).toBe("/api/v0/projects");
		expect(opts.headers).toEqual({ "Content-Type": "application/json" });
	});
});
