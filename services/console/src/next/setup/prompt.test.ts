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

	const WHERE =
		"If the setup's pull request is merged, start a new branch from the updated `trunk` and open another pull request. If it is not, make the change on the setup's branch.";
	const DETACHED =
		"In each job whose `bencher run` has `--image`, add `--detach`, remove `--error-on-alert`, and remove the write permissions for checks and pull requests.";
	const DROPPED =
		"In each Bencher workflow, remove `BENCHER_API_KEY`, and add the permission `id-token: write` to the job that runs `bencher`. A job with this permission must not run the repository's code outside of `docker build`. If one job runs the benchmarks and sends the results, first split it in 2, as the page of your harness at https://bencher.acme.dev/docs/harnesses/llms.txt shows. A job with `--build-time`, and a job of another CI than GitHub Actions, keeps its key.";
	const DELETE =
		"After the merge, if no job needs the key, run `gh secret delete BENCHER_API_KEY`.";

	// Kills a change that starts from a branch the repository does not have, that
	// gives the repository's own code a token, that detaches a run of no image or of a
	// repository with no link, and one that deletes a key which a job still needs.
	test("each late change says where it starts and all that it changes", () => {
		const run = `Run \`${initCommand(OWN, "widgets")}\`. ${WHERE}`;
		expect(detachPrompt(OWN, "widgets", "trunk")).toBe(
			`Move the Bencher jobs of this repository to detached runs.\n${run}\n${DETACHED}`,
		);
		const title =
			"Move the Bencher jobs of this repository from the API key to GitHub's OIDC token.";
		expect(dropKeyPrompt(OWN, "widgets", "trunk", "detach")).toBe(
			[title, run, DROPPED, DETACHED, DELETE].join("\n"),
		);
		expect(dropKeyPrompt(OWN, "widgets", "trunk", "wait")).toBe(
			[title, run, DROPPED, DELETE].join("\n"),
		);
		expect(detachPrompt(CLOUD, "widgets", undefined)).toContain(
			"from the updated default branch and",
		);
	});
});
