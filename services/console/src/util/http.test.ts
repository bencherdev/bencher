import axios, { AxiosError } from "axios";
import { afterEach, describe, expect, test, vi } from "vitest";
import { apiUrl, getOptions, postOptions, pathOptions } from "./http";

const { adapter } = axios.defaults;

afterEach(() => {
	Object.assign(axios.defaults, { adapter });
});

describe("httpPost", () => {
	// A fresh sign-in, in another tab, gives the session a new cookie, and
	// refuses a request on its way with the old one. Kills a classic page that
	// signs the reader out for it.
	test("a request refused with a 401 goes again", async () => {
		const statuses = [401, 201];
		const sent: unknown[] = [];
		axios.defaults.adapter = async (config) => {
			sent.push(config.data);
			const status = statuses.shift() ?? 500;
			const response = {
				status,
				statusText: "",
				headers: {},
				data: {},
				config,
			};
			if (status === 201) {
				return response;
			}
			throw new AxiosError("No", undefined, config, undefined, response);
		};
		// The page's client takes the adapter as it is made.
		vi.resetModules();
		const { httpPost } = await import("./http");
		expect((await httpPost("/v0/projects", { name: "x" })).status).toBe(201);
		expect(sent).toEqual(['{"name":"x"}', '{"name":"x"}']);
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

describe("postOptions", () => {
	test("returns POST config with data and no Authorization", () => {
		const data = { name: "test" };
		const opts = postOptions("/v0/projects", data);
		expect(opts.method).toBe("POST");
		expect(opts.data).toEqual(data);
		expect(opts.headers).toEqual({ "Content-Type": "application/json" });
	});
});

describe("pathOptions", () => {
	test("returns PATCH config", () => {
		const data = { name: "patched" };
		const opts = pathOptions("/v0/projects/slug", data);
		expect(opts.method).toBe("PATCH");
		expect(opts.data).toEqual(data);
	});
});
