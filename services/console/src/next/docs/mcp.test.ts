import { expect, test } from "vitest";
import { MCP_CONNECTIONS } from "./mcp";

const MCP = "https://mcp.bencher.dev/mcp";
const connection = (label: string) =>
	MCP_CONNECTIONS.find((each) => each.label === label);

// Kills a Connect the MCP item that adds another server, or none, to its tool.
test("each tool reaches Bencher Cloud's MCP server", () => {
	expect(MCP_CONNECTIONS.map(({ label }) => label)).toEqual([
		"Claude Code",
		"Cursor",
		"VS Code",
		"Claude connector",
	]);
	expect(connection("Claude Code")?.copy).toBe(
		`claude mcp add --transport http bencher ${MCP}`,
	);
	const cursor = new URL(connection("Cursor")?.href ?? "");
	expect(cursor.protocol).toBe("cursor:");
	expect(cursor.searchParams.get("name")).toBe("bencher");
	expect(JSON.parse(atob(cursor.searchParams.get("config") ?? ""))).toEqual({
		url: MCP,
	});
	const vscode = connection("VS Code")?.href ?? "";
	expect(vscode.startsWith("vscode:mcp/install?")).toBe(true);
	expect(JSON.parse(decodeURIComponent(vscode.split("?")[1] ?? ""))).toEqual({
		name: "bencher",
		type: "http",
		url: MCP,
	});
	expect(connection("Claude connector")).toEqual({
		label: "Claude connector",
		href: "https://claude.ai/directory/bencher",
		external: true,
	});
});
