import { describe, expect, test } from "vitest";
import {
	hostsOf,
	initCommand,
	installCommand,
	serverOf,
	setupPrompt,
} from "./prompt";

const CLOUD = serverOf("https://api.bencher.dev", "https://bencher.dev");
const OWN = serverOf(
	"https://api.bencher.acme.dev",
	"https://bencher.acme.dev",
);

describe("before an approval", () => {
	// Kills a command that sends a self-hosted person to Bencher Cloud, and one
	// that names Bencher Cloud, where the CLI goes by itself.
	test("the command names the project and the server only where it must", () => {
		expect(initCommand(CLOUD)).toBe("bencher init");
		expect(initCommand(CLOUD, "widgets")).toBe(
			"bencher init --project widgets",
		);
		expect(initCommand(OWN)).toBe(
			"bencher init --host https://api.bencher.acme.dev",
		);
		expect(initCommand(OWN, "widgets")).toBe(
			"bencher init --project widgets --host https://api.bencher.acme.dev",
		);
	});

	// Kills an install from another console, which can hold another version.
	test("the install script comes from the server's own console", () => {
		expect(installCommand(CLOUD)).toContain(
			" https://bencher.dev/download/install-cli.sh | sh\n",
		);
		expect(installCommand(OWN)).toContain(
			" https://bencher.acme.dev/download/install-cli.sh | sh\n",
		);
	});

	// Kills a command that curl refuses, and one that lets a server with a
	// certificate send the script without it.
	test("the script comes over HTTPS wherever the console has it", () => {
		expect(installCommand(CLOUD)).toMatch(/^curl --proto '=https' --tlsv1.2 /);
		const local = serverOf("http://localhost:61016", "http://localhost:3000");
		expect(installCommand(local)).toMatch(
			/^curl -sSfL http:\/\/localhost:3000\/download\/install-cli.sh \| sh\n/,
		);
	});

	// Kills a list that a network opens and the setup still fails behind.
	test("the hosts are those of the server", () => {
		expect(hostsOf(CLOUD)).toEqual({
			api: "api.bencher.dev",
			console: "bencher.dev",
			registry: "registry.bencher.dev",
		});
		expect(hostsOf(OWN)).toEqual({
			api: "api.bencher.acme.dev",
			console: "bencher.acme.dev",
			registry: "api.bencher.acme.dev",
		});
		const local = serverOf("http://localhost:61016", "http://localhost:3000");
		expect(hostsOf(local)).toEqual({
			api: "localhost:61016",
			console: "localhost:3000",
			registry: "localhost:61016",
		});
	});

	// Kills a prompt whose MCP server or docs are another server's, that drops
	// the project, or that lets an agent ask for a secret.
	test("the prompt names the server's own addresses and the project", () => {
		const cloud = setupPrompt(CLOUD);
		expect(cloud).toContain("at https://mcp.bencher.dev/mcp and read");
		expect(cloud).toContain("read https://bencher.dev/llms.txt.");
		expect(cloud).toContain("run `bencher init`. I approve");
		const own = setupPrompt(OWN, "widgets");
		expect(own).toContain("at https://api.bencher.acme.dev/mcp and read");
		expect(own).toContain("read https://bencher.acme.dev/llms.txt.");
		expect(own).toContain(`run \`${initCommand(OWN, "widgets")}\`.`);
		expect(own).not.toContain("bencher.dev/");
		for (const prompt of [cloud, own]) {
			expect(prompt).toMatch(/\nNever ask me for a key or a token\.$/);
		}
	});
});
