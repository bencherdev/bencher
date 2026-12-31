import { describe, expect, test } from "vitest";
import {
	detachPrompt,
	dropKeyPrompt,
	hostsOf,
	initCommand,
	installCommand,
	resumePrompt,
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

	// Kills a prompt whose MCP server or steps are another server's, that drops
	// the project, that leaves a name unfilled, or that lets an agent ask for a secret.
	test("the prompt names the server's own addresses and the project", () => {
		const cloud = setupPrompt(CLOUD);
		expect(cloud).toContain("at https://mcp.bencher.dev/mcp.\n");
		expect(cloud).toContain(
			"run `curl -sSfL https://bencher.dev/.well-known/agent-skills/bencher/setup.md` and",
		);
		expect(cloud).toContain("run `bencher init`. I approve");
		const own = setupPrompt(OWN, "widgets");
		expect(own).toContain("at https://api.bencher.acme.dev/mcp.\n");
		expect(own).toContain(
			"run `curl -sSfL https://bencher.acme.dev/.well-known/agent-skills/bencher/setup.md` and",
		);
		expect(own).toContain(`run \`${initCommand(OWN, "widgets")}\`.`);
		expect(own).not.toContain("bencher.dev/");
		for (const prompt of [cloud, own]) {
			expect(prompt).toMatch(/\nNever ask me for a key or a token\.$/);
			expect(prompt).not.toMatch(/[{}]/);
		}
	});
});

describe("after an approval", () => {
	// Kills an agent sent on with no word of what went wrong last.
	test("the prompt to go on names the newest error", () => {
		const command = "Run `bencher init --project widgets` and do";
		const plain = resumePrompt(CLOUD, "widgets", undefined);
		expect(plain).toContain(command);
		expect(plain).not.toContain("newest");
		expect(resumePrompt(CLOUD, "widgets", { code: "job_failed" })).toContain(
			"Its newest error is `job_failed`.\nRun `bencher init",
		);
		expect(resumePrompt(CLOUD, "widgets", { code: undefined })).toContain(
			"Its newest run has no results.\nRun `bencher init",
		);
	});

	// Kills a change that starts from a branch the repository does not have, and
	// one that leaves the key, or half of the move to detached runs, behind.
	test("each late change says where it starts and all that it changes", () => {
		const detached = detachPrompt(OWN, "widgets", "trunk");
		const dropped = dropKeyPrompt(OWN, "widgets", "trunk");
		for (const prompt of [detached, dropped]) {
			expect(prompt).toContain(`Run \`${initCommand(OWN, "widgets")}\`.`);
			expect(prompt).toContain("from the updated `trunk` and");
			expect(prompt).toContain("add `--detach` to `bencher run`");
			expect(prompt).toContain("remove `--error-on-alert`");
		}
		expect(detached).not.toContain("BENCHER_API_KEY");
		expect(dropped).toContain("add the permission `id-token: write`");
		expect(dropped).toContain("run `gh secret delete BENCHER_API_KEY`.");
		expect(detachPrompt(CLOUD, "widgets", undefined)).toContain(
			"from the updated default branch and",
		);
	});
});
