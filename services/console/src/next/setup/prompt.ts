import { runHost } from "../project";

/** The server that a setup is for. */
export interface Server {
	/** The API's URL, unless it is Bencher Cloud's, where the CLI goes by itself. */
	api: string | undefined;
	/** The console, which serves the install script and `llms.txt`. */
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

/** What a person gives their coding agent to set Bencher up. */
export const setupPrompt = (server: Server, project?: string) => {
	const mcp =
		server.api === undefined
			? "https://mcp.bencher.dev/mcp"
			: `${server.api}/mcp`;
	return `Set up Bencher for this repository.
1. Install the Bencher plugin. In Claude Code, run:
     claude plugin marketplace add bencherdev/bencher
     claude plugin install bencher@bencher
   If you cannot install plugins, add the Bencher MCP server at ${mcp} and read ${server.console}/llms.txt.
2. Install the Bencher CLI if it is missing, and run \`${initCommand(server, project)}\`. I approve the setup in the browser.
3. Make the baseline of the default branch.
4. Open one pull request with the benchmarks, the Dockerfile, and the CI workflows, and wait for its check.
Never ask me for a key or a token.`;
};
