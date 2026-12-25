import { existsSync, readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, test } from "vitest";
import { Language } from "../../../i18n/ui";
import { redirectOf } from "../redirects";
import {
	REGISTRY,
	apiGroups,
	apiStrings,
	curlOf,
	groupHref,
	openapiOperation,
	operationAnchor,
	operationExtra,
} from "./api";
import {
	argAnchor,
	argGroups,
	argSyntax,
	cliStrings,
	commandHref,
	commandOf,
	commands,
} from "./cli";
import { errorCodes, errorHref, errorKinds, fixesOf } from "./errors";
import OPERATIONS from "./operations.json";
import { commandPaths, errorPaths, groupPaths } from "./paths";
import { segments } from "./prose";

const CONTENT = new URL("../../../content/", import.meta.url);

const REPO = new URL("../../../../../../", import.meta.url);

/** Each file of Rust source under the API's own crates, by its text. */
const apiSources = () =>
	readdirSync(new URL("lib/", REPO))
		.filter((name) => name.startsWith("api_"))
		.flatMap((name) => {
			const src = new URL(`lib/${name}/src/`, REPO);
			return readdirSync(fileURLToPath(src), { recursive: true })
				.map(String)
				.filter((file) => file.endsWith(".rs"))
				.map((file) => readFileSync(new URL(file, src), "utf8"));
		});

/** The functions that refuse a credential which is not a browser session, themselves or through one they call: any of their own file, or a public one. */
const sessionEndpoints = () => {
	const files = apiSources().map((source) =>
		[
			...source.matchAll(
				/^(pub(?:\(crate\))? )?(?:async )?fn (\w+)([\s\S]*?)^}/gm,
			),
		].map(([, visibility, name = "", body = ""]) => ({
			shared: visibility !== undefined,
			name,
			body,
			refuses: body.includes("is_session()"),
		})),
	);
	const shared = files
		.flat()
		.filter((each) => each.shared && each.refuses)
		.map(({ name }) => name);
	return new Set(
		files.flatMap((functions) => {
			const checks = new Set([
				...shared,
				...functions.filter(({ refuses }) => refuses).map(({ name }) => name),
			]);
			return functions
				.filter(
					({ body, refuses }) =>
						refuses ||
						[...body.matchAll(/\b(\w+)\(/g)].some(([, call = ""]) =>
							checks.has(call),
						),
				)
				.map(({ name }) => name);
		}),
	);
};

const anchorsOf = (words: string[]) => {
	const command = commandOf(words);
	return command
		? argGroups(command).flatMap((group) => group.args.map(argAnchor))
		: [];
};

describe("the CLI reference", () => {
	// Kills a command with no page, or two commands on one path.
	test("gives every command below `bencher` a page of its own", () => {
		const paths = commandPaths(true).map(({ params }) => params.command);
		expect(paths).toHaveLength(commands().length);
		expect(new Set(paths).size).toBe(paths.length);
		expect(paths).toContain("run");
		expect(paths).toContain("threshold/create");
		expect(paths).toContain("project/key/create");
		expect(commandPaths(false)).toHaveLength(paths.length * 8);
	});

	// Kills a flag anchor that two flags on one page share, so a link lands on the wrong flag.
	test("gives each flag an anchor of its own, its long name", () => {
		for (const command of commands()) {
			const anchors = argGroups(command).flatMap((group) =>
				group.args.map(argAnchor),
			);
			expect(new Set(anchors).size, command.path.join(" ")).toBe(
				anchors.length,
			);
		}
		expect(anchorsOf(["run"])).toEqual(
			expect.arrayContaining(["--threshold-metric", "--key", "command"]),
		);
	});

	// Kills a page that drops the CLI's flag groups, or the backend's flags.
	test("groups `bencher run`'s flags under the CLI's own headings", () => {
		const run = commandOf(["run"]);
		const headings = run ? argGroups(run).map((group) => group.heading) : [];
		expect(headings).toEqual(
			expect.arrayContaining(["Project", "Branch", "Thresholds", "Backend"]),
		);
	});

	test("writes each flag as the CLI does", () => {
		expect(
			argSyntax({
				id: "branch",
				long: "branch",
				takes_value: true,
				value_names: ["BRANCH"],
			}),
		).toBe("--branch <BRANCH>");
		expect(argSyntax({ id: "quiet", long: "quiet", short: "q" })).toBe(
			"-q, --quiet",
		);
		expect(
			argSyntax({ id: "command", value_names: ["COMMAND"], repeatable: true }),
		).toBe("[COMMAND]...");
		// Kills a required argument written as an optional one.
		expect(
			argSyntax({ id: "project", value_names: ["PROJECT"], required: true }),
		).toBe("<PROJECT>");
	});

	test("links a command in each locale", () => {
		const create = commandOf(["threshold", "create"]);
		expect(create && commandHref(create, Language.ja)).toBe(
			"/ja/docs/reference/cli/threshold/create/",
		);
	});

	// Kills a translation file that misses the CLI's own help.
	test("lists the help each page shows", () => {
		const strings = cliStrings();
		expect(strings).toContain("Run benchmarks");
		expect(strings).toContain("Project slug or UUID");
		expect(strings).toContain("Thresholds");
	});
});

describe("the API reference", () => {
	// Kills a group with no page, or no written intro to open it.
	test("gives every group a page with a written intro, and the registry one", () => {
		const tags = groupPaths(true).map(({ params }) => params.group);
		expect(tags).toEqual([...apiGroups().map((group) => group.tag), REGISTRY]);
		for (const tag of tags) {
			expect(existsSync(new URL(`docs-api/en/${tag}.mdx`, CONTENT)), tag).toBe(
				true,
			);
		}
	});

	// Kills an operation with no CLI command and MCP tool decided, and a stale entry.
	test("decides each operation's headers, CLI command, and MCP tool", () => {
		const ids = apiGroups().flatMap((group) =>
			group.operations.map((operation) => operation.operation_id),
		);
		expect(Object.keys(OPERATIONS).sort()).toEqual([...ids].sort());
		for (const id of ids) {
			const extra = operationExtra(id);
			expect(["pub", "key", "session"], id).toContain(extra?.auth);
			if (extra?.cli) {
				const words = extra.cli
					.split(" ")
					.filter((word) => /^[a-z][a-z-]*$/.test(word));
				expect(commandOf(words), `${id}: ${extra.cli}`).toBeDefined();
			}
		}
	});

	// Kills two operations on one page that share an anchor.
	test("gives each operation an anchor of its own", () => {
		const anchors = apiGroups().flatMap((group) =>
			group.operations.map(operationAnchor),
		);
		expect(new Set(anchors).size).toBe(anchors.length);
	});

	// Kills a public operation said to need a key, by the words its own description uses.
	test("asks for no key where the description asks for none", () => {
		for (const group of apiGroups()) {
			for (const operation of group.operations) {
				const description = String(openapiOperation(operation)?.description);
				if (
					description.includes(
						"If the project is public, then the user does not need to be authenticated",
					)
				) {
					expect(
						operationExtra(operation.operation_id)?.auth,
						operation.operation_id,
					).toBe("pub");
				}
			}
		}
		expect(operationExtra("server_health_get")?.auth).toBe("pub");
	});

	// Kills a sample, or a line of CLI help, that sends a reader to a call the API refuses without
	// a browser session. The list is the API's own source: each endpoint that checks for one.
	test("marks the operations that take a browser session alone", () => {
		const refusing = sessionEndpoints();
		// The update takes an API key too, and refuses it for 3 of its fields, which its description names.
		expect(refusing.delete("user_patch")).toBe(true);
		const ids = Object.keys(OPERATIONS);
		const marked = ids.filter((id) => operationExtra(id)?.auth === "session");
		expect(marked.sort()).toEqual(ids.filter((id) => refusing.has(id)).sort());
		expect(marked.length).toBeGreaterThan(10);
		const commandsOf = [
			...marked.flatMap((id) => operationExtra(id)?.cli ?? []),
			// The plan has no page in the API reference.
			...(refusing.has("org_plan_post") ? ["plan create"] : []),
			...(refusing.has("org_plan_patch") ? ["plan update"] : []),
		];
		for (const cli of commandsOf) {
			const command = commandOf(
				cli.split(" ").filter((word) => /^[a-z][a-z-]*$/.test(word)),
			);
			expect(command?.long_about, cli).toContain("only from a browser session");
		}
		for (const id of marked) {
			expect(
				curlOf({ method: "GET", path: "/" }, operationExtra(id)),
			).toBeUndefined();
		}
	});

	// Kills an MCP tool that works on a project and that no operation names, so its
	// page cannot say that it exists. A tool that reads the docs has no operation.
	test("names every MCP tool that works on a project", () => {
		const source = readFileSync(
			new URL("plus/api_mcp/src/tools/mod.rs", REPO),
			"utf8",
		);
		const names = source.slice(
			source.indexOf("fn name(self)"),
			source.indexOf("fn title(self)"),
		);
		const [, docs = ""] =
			/fn reads_docs\(self\) -> bool \{([^}]*)\}/.exec(source) ?? [];
		const tools = [...names.matchAll(/Self::(\w+) => "([a-z_]+)"/g)]
			.filter(([, variant]) => !new RegExp(`\\bSelf::${variant}\\b`).test(docs))
			.map(([, , tool]) => tool);
		expect(tools.length).toBeGreaterThan(30);
		const named = Object.keys(OPERATIONS).map((id) => operationExtra(id)?.mcp);
		expect(tools.filter((tool) => !named.includes(tool))).toEqual([]);
	});

	test("calls an operation with the API key from the environment, never a key", () => {
		expect(
			curlOf(
				{ method: "PATCH", path: "/v0/projects/{project}/alerts/{alert}" },
				{ auth: "key" },
			),
		).toBe(
			[
				"curl --request PATCH \\",
				'  --url "https://api.bencher.dev/v0/projects/{project}/alerts/{alert}" \\',
				'  --header "Authorization: Bearer $BENCHER_API_KEY" \\',
				'  --header "Content-Type: application/json" \\',
				"  --data @body.json",
			].join("\n"),
		);
		expect(
			curlOf(
				{ method: "GET", path: "/v0/projects/{project}/alerts" },
				{ auth: "pub" },
			),
		).toBe(
			'curl --request GET \\\n  --url "https://api.bencher.dev/v0/projects/{project}/alerts"',
		);
	});

	// Kills a sample that sends JSON where the API takes bytes, leaves out what the
	// API requires, or sends a body that it does not take.
	test("sends what the operation takes, and no more", () => {
		const curl = (id: string) => {
			const operation = apiGroups()
				.flatMap((group) => group.operations)
				.find((each) => each.operation_id === id);
			return operation && curlOf(operation, operationExtra(id));
		};
		const upload = curl("proj_artifact_upload_patch");
		expect(upload).toContain("?offset={offset}");
		expect(upload).toContain("Content-Type: application/octet-stream");
		expect(upload).toContain("--data-binary @chunk");
		expect(curl("runner_key_post")).not.toContain("--data");
		expect(curl("proj_alerts_get")).not.toContain("Content-Type");
	});

	// Kills an old API page that strands its readers.
	test("lands every old API page on its group", () => {
		expect(redirectOf("/docs/api/projects/alerts/")).toBe(groupHref("alerts"));
		expect(redirectOf("/ko/docs/api/server/runner-specs/")).toBe(
			groupHref("specs", Language.ko),
		);
		expect(redirectOf("/docs/api/projects/perf/")).toBe(groupHref("projects"));
		expect(redirectOf("/docs/api/users/tokens/")).toBe(groupHref("keys"));
		expect(redirectOf("/docs/api/projects/")).toBeUndefined();
	});

	test("lists the descriptions each page shows", () => {
		const strings = apiStrings();
		expect(strings.size).toBeGreaterThan(100);
		expect(strings).toContain("List alerts for a project");
	});
});

describe("a generated description", () => {
	// Kills a fix whose link shows the backticks of the flag it names.
	test("draws the inline code of its text and of its links", () => {
		expect(
			segments(
				"Set `project` with [`--project`](/docs/a/) or [the flag](/b/).",
			),
		).toEqual([
			{ kind: "text", text: "Set " },
			{ kind: "code", text: "project" },
			{ kind: "text", text: " with " },
			{
				kind: "link",
				words: [{ kind: "code", text: "--project" }],
				href: "/docs/a/",
			},
			{ kind: "text", text: " or " },
			{
				kind: "link",
				words: [{ kind: "text", text: "the flag" }],
				href: "/b/",
			},
			{ kind: "text", text: "." },
		]);
	});

	// Kills an address that a reader must copy by hand, and one whose link takes
	// the punctuation after it.
	test("links a bare address, and not the punctuation after it", () => {
		const link = (href: string) => ({
			kind: "link",
			words: [{ kind: "text", text: href }],
			href,
		});
		expect(
			segments("See https://a.dev/docs/x.txt-y#z, or https://a.dev/b/。"),
		).toEqual([
			{ kind: "text", text: "See " },
			link("https://a.dev/docs/x.txt-y#z"),
			{ kind: "text", text: ", or " },
			link("https://a.dev/b/"),
			{ kind: "text", text: "。" },
		]);
		expect(segments("Set `https://a.dev`")).toContainEqual({
			kind: "code",
			text: "https://a.dev",
		});
	});
});

describe("the error reference", () => {
	// Kills a code with no page, or no fix to read on it.
	test("gives every code a page and an English fix", () => {
		const codes = errorCodes().map((entry) => entry.code);
		expect(errorPaths(true).map(({ params }) => params.code)).toEqual(codes);
		const fixes = fixesOf(Language.en) ?? {};
		expect(Object.keys(fixes).sort()).toEqual([...codes].sort());
		for (const code of codes) {
			expect(fixes[code]?.trim().length, code).toBeGreaterThan(0);
		}
	});

	// Kills a code that no kind takes, so the errors' own page leaves it out, and a list out of order.
	test("lists every code under one kind, in alphabetical order", () => {
		const kinds = errorKinds();
		const codes = kinds.flatMap((kind) => kind.codes.map(({ code }) => code));
		expect([...codes].sort()).toEqual(
			errorCodes()
				.map(({ code }) => code)
				.sort(),
		);
		for (const { id, codes } of kinds) {
			expect(codes.length, id).toBeGreaterThan(0);
			const names = codes.map(({ code }) => code);
			expect(names).toEqual([...names].sort());
		}
	});

	// Kills a fix that names a command the API refuses, so it leads to a second error.
	test("names no command that takes a browser session", () => {
		const refused = commands()
			.filter((command) =>
				command.long_about?.includes("only from a browser session"),
			)
			.map((command) => commandHref(command));
		expect(refused.length).toBeGreaterThan(10);
		for (const [code, fix] of Object.entries(fixesOf(Language.en) ?? {})) {
			for (const { kind, ...segment } of segments(fix)) {
				if (kind !== "link" || !("href" in segment)) {
					continue;
				}
				const [page, flag] = segment.href.split("#");
				// These fixes explain the value of a flag that the reader has already
				// given, or name a flag that the API takes from an API key.
				if (
					![
						"--subscription",
						"--checkout",
						"--slug",
						"--digest",
						"--usage-alert",
					].includes(flag ?? "")
				) {
					expect(refused, `${code}: ${segment.href}`).not.toContain(page);
				}
			}
		}
	});

	// Kills an error URL that drifts from the one the API and the CLI print.
	test("serves each code at the URL its message carries", () => {
		expect(errorHref("project_not_found")).toBe(
			"/docs/reference/errors/project_not_found/",
		);
	});
});
