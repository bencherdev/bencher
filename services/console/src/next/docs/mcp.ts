/** Bencher Cloud's MCP server, which Connect the MCP adds to the reader's tools. */
const MCP_URL = "https://mcp.bencher.dev/mcp";

export interface Connection {
	label: string;
	/** A command the reader runs, which the item copies. */
	copy?: string;
	/** A link that installs the server, or the directory that offers it. */
	href?: string;
	external?: boolean;
}

/** Each tool Connect the MCP reaches, in the menu's order. */
export const MCP_CONNECTIONS: readonly Connection[] = [
	{
		label: "Claude Code",
		copy: `claude mcp add --transport http bencher ${MCP_URL}`,
	},
	{
		label: "Cursor",
		href: `cursor://anysphere.cursor-deeplink/mcp/install?${new URLSearchParams(
			{
				name: "bencher",
				config: btoa(JSON.stringify({ url: MCP_URL })),
			},
		)}`,
	},
	{
		label: "VS Code",
		href: `vscode:mcp/install?${encodeURIComponent(
			JSON.stringify({ name: "bencher", type: "http", url: MCP_URL }),
		)}`,
	},
	{
		label: "Claude connector",
		href: "https://claude.ai/directory/bencher",
		external: true,
	},
];
