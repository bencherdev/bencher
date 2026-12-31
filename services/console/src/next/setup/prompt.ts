import PROMPT from "../../../../../lib/bencher_json/setup_prompt.txt?raw";
import { runHost } from "../project";
import type { SetupSteps } from "./query";

/** The server that a setup is for. */
export interface Server {
	/** The API's URL, unless it is Bencher Cloud's, where the CLI goes by itself. */
	api: string | undefined;
	/** The console, which serves the install script and the steps for an agent. */
	console: string;
}

const REGISTRY = "registry.bencher.dev";

/** The server at `host`, whose console is at `origin`. */
export const serverOf = (
	host: string | undefined,
	origin = location.origin,
): Server => ({ api: runHost(host), console: origin });

/** What a network must allow, by the name of each. */
export const hostsOf = ({ api, console }: Server) => {
	const name = api === undefined ? "api.bencher.dev" : new URL(api).host;
	return {
		api: name,
		console: new URL(console).host,
		registry: api === undefined ? REGISTRY : name,
	};
};

export const installCommand = ({ console }: Server) => {
	// A server of a person's own can have no certificate, and curl then refuses its script.
	const secure = console.startsWith("https:")
		? "--proto '=https' --tlsv1.2 "
		: "";
	return `curl ${secure}-sSfL ${console}/download/install-cli.sh | sh
export PATH="$HOME/.cargo/bin:$PATH"`;
};

/** The command that starts a setup, or that goes on with the project's own. */
export const initCommand = ({ api }: Server, project?: string) =>
	[
		"bencher init",
		...(project === undefined ? [] : [`--project ${project}`]),
		...(api === undefined ? [] : [`--host ${api}`]),
	].join(" ");

/** What a person gives their coding agent to set Bencher up. The API's MCP server fills in the same text. */
export const setupPrompt = (server: Server, project?: string) => {
	const mcp =
		server.api === undefined
			? "https://mcp.bencher.dev/mcp"
			: `${server.api}/mcp`;
	return PROMPT.trimEnd()
		.replace("{mcp}", mcp)
		.replace("{console}", server.console)
		.replace("{init}", initCommand(server, project));
};

/** What the agent continues a setup with, once it has gone quiet. */
export const resumePrompt = (
	server: Server,
	project: string,
	newest: { code: string | undefined } | undefined,
) => {
	const said =
		newest === undefined
			? ""
			: newest.code === undefined
				? "Its newest run has no results.\n"
				: `Its newest error is \`${newest.code}\`.\n`;
	return `Continue the Bencher setup for this repository.
${said}Run \`${initCommand(server, project)}\` and do the steps that are missing.`;
};

// The change can come after the setup's branch was squashed, where that branch would conflict.
const whereOf = (branch: string | undefined) =>
	`If the setup's pull request is merged, start a new branch from the updated ${branch === undefined ? "default branch" : `\`${branch}\``} and open another pull request. If it is not, make the change on the setup's branch.`;
const DETACHED =
	"In each job whose `bencher run` has `--image`, add `--detach`, remove `--error-on-alert`, and remove the write permissions for checks and pull requests.";

/** What moves the jobs of a repository that was linked late to detached runs. */
export const detachPrompt = (
	server: Server,
	project: string,
	branch: string | undefined,
) => `Move the Bencher jobs of this repository to detached runs.
Run \`${initCommand(server, project)}\`. ${whereOf(branch)}
${DETACHED}`;

/**
 * What takes the key from the jobs of a repository that got CI access late. The
 * page cannot tell a repository on Bare Metal from one on a CI runner, so 1 text
 * has the condition in it. Only a linked repository can detach.
 */
export const dropKeyPrompt = (
	server: Server,
	project: string,
	branch: string | undefined,
	job: SetupSteps["ci"]["job"],
) => `Move the Bencher jobs of this repository from the API key to GitHub's OIDC token.
Run \`${initCommand(server, project)}\`. ${whereOf(branch)}
In each Bencher workflow, remove \`BENCHER_API_KEY\`, and add the permission \`id-token: write\` to the job that runs \`bencher\`. A job with this permission must not run the repository's code outside of \`docker build\`. If one job runs the benchmarks and sends the results, first split it in 2, as the page of your harness at ${server.console}/docs/harnesses/llms.txt shows. A job with \`--build-time\`, and a job of another CI than GitHub Actions, keeps its key.${job === "detach" ? `\n${DETACHED}` : ""}
After the merge, if no job needs the key, run \`gh secret delete BENCHER_API_KEY\`.`;
