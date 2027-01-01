import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { harnessHref, orderedHarnesses } from "../docs/harnesses/harnesses";
import type { JsonSetupBareMetal } from "../../types/bencher";
import {
	type HandBlock,
	type Kind,
	blocksOf,
	edit,
	filesOf,
	isUnfit,
	kindOf,
} from "./commands";
import { type Facts, GITLAB, setupOf } from "./fixtures";
import { CRITERION, HARNESSES } from "./harnesses";
import { type Server, installCommand, serverOf } from "./prompt";
import type { SetupSteps } from "./query";
import { STATES } from "./states";

const handServer = (server: Server) => ({
	api: server.api,
	install: installCommand(server),
});
const CLOUD = handServer(
	serverOf("https://api.bencher.dev", "https://bencher.dev"),
);
const OWN = handServer(
	serverOf("https://api.bencher.acme.dev", "https://bencher.acme.dev"),
);
const bareMetal = (registry: string): JsonSetupBareMetal => ({
	registry,
	image: `${registry}/widgets`,
	platform: "linux/amd64",
	spec: "intel-v1",
	testbed: "intel-v1",
});
const CLOUD_METAL = bareMetal("registry.bencher.dev");
const OWN_METAL = bareMetal("api.bencher.acme.dev");

type Given = Partial<Pick<Kind, "server" | "bareMetal">>;
const handOf = (facts: Facts, given: Given = {}) => {
	const setup = setupOf(facts);
	return blocksOf(
		setup,
		kindOf(setup, {
			server: CLOUD,
			project: "widgets",
			bareMetal: CLOUD_METAL,
			...given,
		}),
	);
};
const titles = (facts: Facts, given?: Given) =>
	handOf(facts, given).map(({ title }) => title);
const textOf = (blocks: HandBlock[], title: string) =>
	blocks.find((block) => block.title === title)?.text ?? "";

const BASE = ".github/workflows/base_bare_metal_benchmarks.yml";
const PULL = ".github/workflows/pr_bare_metal_benchmarks.yml";
const IMAGE = ["Dockerfile", ".dockerignore"];
const OTHER: Facts = {
	...GITLAB,
	provider: "other",
	repository: "https://git.acme.dev/acme/widgets",
	key: "created",
};
const WITH_KEY: Facts = { link: "not linked", key: "created" };
const SELF_HOSTED: Given = { server: OWN, bareMetal: OWN_METAL };
const NO_RUNNER: Given = { server: OWN, bareMetal: undefined };
const LATE: Facts = {
	base: "done",
	check: "done",
	key: "used",
	link: "just linked",
	change: "drop_key",
};

/** Each kind of setup, whose commands and files have a file of their own in `hand/`. */
const KINDS: Record<string, { facts: Facts; given?: Given }> = {
	"github-linked": { facts: {} },
	"github-not-linked": { facts: { link: "not linked" } },
	"github-key": { facts: WITH_KEY },
	"github-fork": { facts: { link: "needs push", push: false } },
	"github-fork-key": {
		facts: { ...WITH_KEY, link: undefined, push: false },
	},
	"github-unknown-branch": { facts: { default_branch: undefined } },
	"github-no-runner": { facts: {}, given: NO_RUNNER },
	"github-key-no-runner": { facts: WITH_KEY, given: NO_RUNNER },
	"github-fork-no-runner": {
		facts: { link: undefined, push: false },
		given: NO_RUNNER,
	},
	"self-hosted": { facts: { link: undefined }, given: SELF_HOSTED },
	"self-hosted-key": {
		facts: { ...WITH_KEY, link: undefined, server_github: false },
		given: SELF_HOSTED,
	},
	gitlab: { facts: { ...GITLAB, key: "created" } },
	"gitlab-self-hosted": {
		facts: { ...GITLAB, key: "created" },
		given: SELF_HOSTED,
	},
	"gitlab-no-runner": {
		facts: { ...GITLAB, key: "created" },
		given: NO_RUNNER,
	},
	other: { facts: OTHER },
	"other-no-runner": { facts: OTHER, given: NO_RUNNER },
	"late-detach": {
		facts: { base: "done", check: "done", change: "detach" },
	},
	"late-drop-key": { facts: LATE },
	"late-drop-key-no-runner": { facts: LATE, given: NO_RUNNER },
};

describe("each kind of setup", () => {
	// Kills a command or a file that differs in any character from what was read
	// and run for its kind.
	for (const [name, { facts, given }] of Object.entries(KINDS)) {
		test(name, async () => {
			const text = handOf(facts, given)
				.map(
					({ title, text }, index) =>
						`##### ${index + 1} · ${title}\n${text}\n`,
				)
				.join("\n");
			await expect(text).toMatchFileSnapshot(`hand/${name}.txt`);
		});
	}
});

/** Every kind, with its text as one. */
const every = Object.entries(KINDS).map(
	([name, { facts, given }]) =>
		[
			name,
			handOf(facts, given)
				.map(({ text }) => text)
				.join("\n"),
		] as const,
);

describe("the docs' samples", () => {
	// Kills a sample that changed in the docs and leaves its old part, such as
	// another project's name, in what a person copies.
	test("a sample that lost a part stops the build's tests", () => {
		expect(edit("a b a", [["a", "$&"]])).toBe("$& b $&");
		expect(() => edit("a b", [["c", "d"]])).toThrow("no longer has: c");
	});

	// Kills a command for the docs' project, one that shows a key, and one that
	// loses its branch or its server.
	test("nothing of a sample's own is left, and no value is empty", () => {
		for (const [name, text] of every) {
			expect(text, name).not.toContain("project-abc4567");
			expect(text, name).not.toMatch(/bencher_(run|user)_\w{8}/);
			expect(text, name).not.toMatch(/undefined|--[a-z-]+ (""|'')/);
			expect(text, name).not.toMatch(/--branch\s*(\\|$)/m);
			// The action, its docs, and the installer's own tool stay Bencher's.
			if (KINDS[name]?.given?.server === OWN) {
				expect(text, name).not.toMatch(
					/registry\.bencher\.dev|\/\/bencher\.dev/,
				);
			}
		}
	});

	// Kills a command of a self-hosted server that goes to Bencher Cloud.
	test("off Bencher Cloud every command of the CLI names the server", () => {
		for (const [name, { given }] of Object.entries(KINDS)) {
			const text = every.find(([each]) => each === name)?.[1] ?? "";
			const commands = text
				.replaceAll(/\\\n\s*/g, "")
				.split("\n")
				.filter((line) => /^\W*bencher (run|auth) /.test(line));
			for (const command of commands) {
				expect(
					command.includes("--host https://api.bencher.acme.dev"),
					name,
				).toBe(given?.server === OWN);
			}
		}
	});
});

describe("the base branch", () => {
	const all = (default_branch: string | undefined, facts: Facts = {}) =>
		handOf({ ...facts, default_branch })
			.map(({ text }) => text)
			.join("\n");

	// Kills a workflow that waits for pushes to a branch the repository does not have.
	test("it is in each command, file, and rule", () => {
		const github = all("release/2.x");
		expect(github).not.toMatch(/\bmain\b(?!\s*$)/m);
		expect(github).toContain("git switch release/2.x\n");
		expect(github).toContain("    branches: release/2.x\n");
		expect(github.match(/--branch release\/2\.x \\/g)).toHaveLength(2);
		const gitlab = all("trunk", { ...GITLAB, key: "created" });
		expect(gitlab).toContain('$CI_COMMIT_BRANCH == "trunk"');
		expect(gitlab).toContain("--branch trunk \\");
		const other = all("trunk", OTHER);
		expect(other).toContain("--branch trunk \\");
		expect(other).toContain("--start-point trunk \\");
		expect(all("trunk", KINDS["late-detach"]?.facts)).toContain(
			"git switch trunk\n",
		);
	});

	// Kills a branch of the approval that runs a command of its own in the
	// person's terminal or in the repository's CI.
	test("a name that a shell, a workflow, or git would read is left to the person", () => {
		for (const name of [
			`$(touch$\{IFS}x)`,
			"a;b",
			"a`b`",
			"a'b",
			'a"b',
			"a&b",
			`$\{{secrets.X}}`,
			"a|b",
			"c++",
			"a#b",
			"a%b",
			"a!b",
			"a~b",
			"a*b",
			"a b",
			"--orphan",
			"-release",
		]) {
			const text = all(name);
			expect(text, name).not.toContain(name);
			expect(text, name).toContain("--branch <base branch> \\");
			expect(text, name).toContain("git switch <base branch>\n");
		}
		expect(all("主线/ветка")).toContain("--branch 主线/ветка \\");
	});

	// Kills a branch that YAML reads as a number or as true.
	test("a workflow quotes a name that is another kind of value in YAML", () => {
		for (const name of ["1.0", "true", "No", "on", "2026", "null", "y", "n"]) {
			expect(all(name), name).toContain(`    branches: "${name}"\n`);
		}
		expect(all(undefined)).toContain('    branches: "<base branch>"\n');
	});
});

/** The words of the Bencher skill, with each command on one line. */
const skill = (file: string) =>
	readFileSync(
		new URL(
			`../../../../../plugins/bencher/skills/bencher/${file}.md`,
			import.meta.url,
		),
		"utf8",
	)
		.split(/\s+/)
		.filter((word) => word !== "\\")
		.join(" ");
/** The threshold flags of each `bencher run`, in order. */
const thresholds = (text: string) =>
	text
		.replaceAll(/\\\n\s*/g, "")
		.split("\n")
		.filter((line) => /bencher run /.test(line))
		.map((line) => (line.match(/--threshold-\S+ \S+/g) ?? []).join(" "));
const LATENCY = "--threshold-measure latency --threshold-metric typical";
const CHANGEPOINT =
	"--threshold-test changepoint --threshold-max-sample-size 64 --threshold-upper-boundary 0.05 --threshold-significance 0.001";
const percentage = (boundary: string) =>
	`--threshold-test percentage --threshold-max-sample-size 1 --threshold-upper-boundary ${boundary}`;

// Kills a threshold that differs from the one that an agent gives the same run,
// and a boundary of a shared machine on bare metal.
test("each run has the thresholds of the Bencher skill", () => {
	expect(skill("ci")).toContain(`\`${CHANGEPOINT}\``);
	expect(skill("ci")).toContain(`${LATENCY} ${percentage("0.20")}`);
	expect(skill("thresholds")).toContain("| Bare Metal | `0.05` |");
	for (const [name, text] of every) {
		const boundary =
			KINDS[name]?.given?.bareMetal !== undefined ? "0.05" : "0.20";
		const isNoRunner = name.endsWith("no-runner");
		const found = thresholds(text);
		expect(found.length, name).toBeGreaterThan(1);
		for (const flags of found) {
			expect(
				[
					`${LATENCY} ${CHANGEPOINT}`,
					`${LATENCY} ${percentage(isNoRunner ? boundary : "0.05")}`,
				],
				name,
			).toContain(flags);
		}
		expect(new Set(found).size, name).toBe(2);
	}
});

// Kills a pull request that is compared with an older push of its own, or with
// nothing, and one whose check never fails.
test("each pull request starts from its base branch, and fails on an alert or posts later", () => {
	for (const [name, text] of every) {
		const runs = text
			.replaceAll(/\\\n\s*/g, "")
			.split("\n")
			.filter((line) => line.includes("--threshold-test percentage"));
		for (const run of runs) {
			expect(run, name).toMatch(/--start-point \S/);
			expect(run, name).toContain("--start-point-reset ");
			expect(run.includes("--error-on-alert"), name).toBe(
				!run.includes("--detach"),
			);
		}
	}
});

// Kills a push or a run that goes on after Docker's sign-in was refused, where a person
// pastes all of it at once. A job of GitHub Actions or GitLab stops there by itself.
test("nothing is pushed or run after a sign-in that failed", () => {
	let count = 0;
	for (const [name, { facts, given }] of Object.entries(KINDS)) {
		for (const { title, text } of handOf(facts, given)) {
			if (/\.ya?ml$/.test(title) || !text.includes("docker push")) {
				continue;
			}
			count += 1;
			expect(text, `${name}: ${title}`).toMatch(
				/^bencher auth docker --project widgets(?: --\S+ \S+)* &&\ndocker push "\S+" &&\nbencher run \\$/m,
			);
		}
	}
	expect(count).toBeGreaterThan(10);
});

/** The jobs of a workflow. */
const jobsIn = (text: string) =>
	text.split(/^jobs:\n/m)[1]?.split(/^(?= {2}[\w-]+:$)/m) ?? [];

// Kills a file that gives the repository's own code a token of GitHub's, and one whose job has
// 2 credentials or none.
test("a job with a token of GitHub's runs none of the repository's code outside of Docker", () => {
	let count = 0;
	for (const [name, { facts, given }] of Object.entries(KINDS)) {
		for (const { title, text } of handOf(facts, given)) {
			for (const job of title.startsWith(".github/") ? jobsIn(text) : []) {
				const signsIn = job.includes("id-token: write");
				expect(
					[signsIn, job.includes("secrets.BENCHER_API_KEY")].filter(Boolean),
					`${name}: ${title}`,
				).toHaveLength(/\bbencher run\b/.test(job) ? 1 : 0);
				if (signsIn) {
					count += 1;
					expect(job, name).not.toMatch(
						/cargo|npm|uses: (?!actions\/|bencher)/,
					);
				}
			}
		}
	}
	expect(count).toBeGreaterThan(12);
});

describe("the Bencher skill's files", () => {
	/** The files that an agent writes for a setup, as the skill has them. */
	const inSkill = (file: string) => {
		const text = readFileSync(
			new URL(
				`../../../../../plugins/bencher/skills/bencher/${file}.md`,
				import.meta.url,
			),
			"utf8",
		);
		return new Map(
			[...text.matchAll(/^```yaml title="([^"]+)"\n([\s\S]*?)^```$/gm)].map(
				([, title = "", code = ""]) => [title, code],
			),
		);
	};
	/** The same files by hand, for the example project of the skill, with its own Dockerfile, and with no comment. */
	const byHand = (facts: Facts) => {
		const setup = setupOf(facts);
		const kind = kindOf(setup, {
			server: CLOUD,
			project: "my-project",
			bareMetal: CLOUD_METAL,
		});
		return filesOf(kind).map(({ path, text }) => ({
			path,
			text: `${text}\n`
				.replaceAll("docker build ", "docker build --file bencher.Dockerfile ")
				.replaceAll(`'\${{ secrets.GITHUB_TOKEN }}'`, "<token>")
				.replace(/^ *# (?!DO NOT REMOVE).*\n/gm, ""),
		}));
	};

	// Kills a workflow of an agent that differs from that of a person who does the same setup.
	test("the 2 workflows of setup.md are those of By hand", () => {
		const files = inSkill("setup");
		const waits: Facts = { link: "not linked" };
		const hand = byHand(waits);
		expect(hand.map(({ path }) => path)).toEqual([BASE, PULL]);
		for (const { path, text } of hand) {
			expect(files.get(path), path).toBe(text);
		}
		// What the step says for a setup whose jobs detach.
		for (const { path, text } of byHand({})) {
			const detached = files
				.get(path)
				?.replace(/^ +(?:checks|pull-requests): write\n/gm, "")
				.replace(/^ +--error-on-alert \\\n/gm, "")
				.replace(
					/^( +)--image .*\n/gm,
					(line, indent) => `${line}${indent}--detach \\\n`,
				);
			expect(detached, path).toBe(text);
		}
	});

	test("the file of setup-gitlab.md is that of By hand, with the key in its variable", () => {
		const [file, ...others] = byHand({ ...GITLAB, key: "created" });
		expect(others).toEqual([]);
		expect(inSkill("setup-gitlab").get(file?.path ?? "")).toBe(
			file?.text
				.replace(/^ +--key "\$BENCHER_API_KEY" \\\n/gm, "")
				.replace(' --key "$BENCHER_API_KEY"', ""),
		);
	});
});

describe("how CI signs in", () => {
	const isWithKey = (facts: Facts) =>
		textOf(handOf(facts), BASE).includes("secrets.BENCHER_API_KEY");

	// Kills files whose job has no credential, or a key that the CI access replaced.
	test("the files have the key only while CI needs it", () => {
		expect(isWithKey({})).toBe(false);
		expect(isWithKey(WITH_KEY)).toBe(true);
		expect(isWithKey({ link: "not linked", key: "not created" })).toBe(true);
		expect(isWithKey({ key: "replaced" })).toBe(false);
	});

	test("once the access ended, a key counts that was made since or that CI uses", () => {
		const ended: Facts = { access: "owner_changed", link: "not linked" };
		expect(isWithKey(ended)).toBe(false);
		expect(isWithKey({ ...ended, key: "created" })).toBe(true);
		expect(isWithKey({ ...ended, key: "replaced" })).toBe(false);
		// The step of the access goes once CI uses the key.
		const setup = setupOf({ ...ended, key: "used" });
		const without: SetupSteps = {
			...setup,
			steps: setup.steps.filter(({ step }) => step !== "ci_access"),
		};
		const given = { server: CLOUD, project: "widgets", bareMetal: CLOUD_METAL };
		expect(kindOf(setup, given).usesKey).toBe(false);
		expect(kindOf(without, given).usesKey).toBe(true);
	});
});

describe("the blocks of each state", () => {
	const START = [...IMAGE, "Baseline"];
	const CI = [BASE, PULL, "Pull request"];

	// Kills a command of a finished step, and a step that is left with none.
	test("a block goes once its step is done or runs", () => {
		for (const base of [
			"waiting",
			"failed",
			"refused",
			"no results",
		] as const) {
			expect(titles({ base }), base).toEqual([...START, ...CI]);
		}
		// The pull request adds the image's files too, and its branch can be another checkout's.
		for (const base of ["queued", "running", "done"] as const) {
			expect(titles({ base }), base).toEqual([...IMAGE, ...CI]);
		}
		for (const pull of ["waiting", "failed", "no results", "fork"] as const) {
			expect(titles({ base: "done", pull }), pull).toEqual([...IMAGE, ...CI]);
		}
		expect(titles({ base: "done", pull: "running" })).toEqual([]);
		// Its run began before that of the base branch was over.
		expect(titles({ base: "just done", pull: "running" })).toEqual([]);
		expect(titles({ base: "done", check: "not compared" })).toEqual([]);
		expect(titles({ base: "done", check: "done" })).toEqual([]);
		// The pull request of an agent makes the baseline, also before its run is known.
		const inPull = setupOf({ base: "in the pull request", pull: "running" });
		for (const setup of [
			inPull,
			{ ...inPull, steps: inPull.steps.map(({ run: _run, ...step }) => step) },
		]) {
			const blocks = blocksOf(
				setup,
				kindOf(setup, {
					server: CLOUD,
					project: "widgets",
					bareMetal: CLOUD_METAL,
				}),
			);
			expect(blocks.map(({ title }) => title)).not.toContain("Baseline");
		}
		expect(titles({ base: "waiting", pull: "running" })).toEqual(START);
	});

	test("a pull request that failed gets another commit", () => {
		const text = textOf(
			handOf({ base: "done", pull: "failed" }),
			"Pull request",
		);
		expect(text).toBe(
			`git add Dockerfile .dockerignore ${BASE} ${PULL}\ngit commit --message "Fix the benchmark job"\ngit push`,
		);
	});

	// Kills a change that comes before its files are on the base branch, and one
	// that deletes a key which CI still uses.
	test("a late change waits for the merge, and the key's secret goes last", () => {
		const done: Facts = { base: "done", check: "done" };
		expect(titles({ ...done, change: "detach" })).toEqual([
			"After #42 is merged",
			...CI,
		]);
		const left: Facts = { key: "used", link: "just linked" };
		expect(titles({ ...done, ...left, change: "drop_key" })).toEqual([
			"After #42 is merged",
			...CI,
			"After this one is merged",
		]);
		expect(titles({ ...done, ...left })).toEqual(["After the merge"]);
		const waits: Facts = { ...left, key: "replaced", base: "done" };
		expect(titles({ ...waits, pull: "waiting", change: "drop_key" })).toEqual([
			...IMAGE,
			...CI,
			"After it is merged",
		]);
		expect(titles({ ...waits, pull: "running", change: "drop_key" })).toEqual(
			[],
		);
		// Kills "#undefined" once the report of the checked pull request is deleted.
		const setup = setupOf({ ...done, change: "detach" });
		const gone: SetupSteps = {
			...setup,
			steps: setup.steps.map(({ run: _run, ...step }) => step),
		};
		const given = { server: CLOUD, project: "widgets", bareMetal: CLOUD_METAL };
		expect(blocksOf(gone, kindOf(gone, given))[0]?.title).toBe(
			"After the pull request is merged",
		);
	});

	// Kills a person who made no baseline before the pull request and is left
	// with a check that never comes.
	test("a pull request before the baseline is merged, and the next one is checked", () => {
		const facts: Facts = { base: "after the merge", check: "not compared" };
		expect(titles(facts)).toEqual(["Merge #42"]);
		expect(titles({ ...facts, base: "just done" })).toEqual([
			"Next pull request",
		]);
		// The pull request of the change is the next one.
		expect(titles({ ...facts, change: "detach" })).toEqual([
			"Merge #42",
			"After #42 is merged",
			...CI,
		]);
		expect(
			titles({ ...facts, base: "just done", change: "detach" }),
		).not.toContain("Next pull request");
		// The base branch runs, and what comes next is not known yet.
		expect(titles({ ...facts, base: "running" })).toEqual([]);
	});

	// Kills an image for a server that runs none, a key for a CI that signs in without one, and
	// a repository on a CI runner that keeps the key after its CI access came.
	test("with no runner there is no image and no baseline, and the change drops the key", () => {
		const files = [
			".github/workflows/base_benchmarks.yml",
			".github/workflows/pr_benchmarks.yml",
		];
		for (const facts of [WITH_KEY, {}, { key: "replaced" }] satisfies Facts[]) {
			expect(titles(facts, NO_RUNNER).slice(0, 3)).toEqual([
				...files,
				"Pull request",
			]);
		}
		expect(titles(LATE, NO_RUNNER)).toEqual([
			"After #42 is merged",
			...files,
			"Pull request",
			"After this one is merged",
		]);
		for (const file of files) {
			const text = textOf(handOf(LATE, NO_RUNNER), file);
			expect(text).not.toContain("BENCHER_API_KEY");
			expect(jobsIn(text)).toHaveLength(2);
		}
		expect(titles({ ...LATE, change: undefined }, NO_RUNNER)).toEqual([
			"After the merge",
		]);
	});

	// Kills a way on for a setup that is over: a merge, or 1 more pull request.
	test("after Checked no pull request is left to merge or to open", () => {
		const given: Given = { server: OWN, bareMetal: undefined };
		for (const base of ["just done", "after the merge"] as const) {
			const facts: Facts = { ...WITH_KEY, base, check: "done" };
			expect(titles(facts, given), base).toEqual([]);
			for (const each of [given, {}]) {
				expect(
					titles({ ...facts, key: "used", link: "linked" }, each),
					base,
				).toEqual(["After the merge"]);
			}
		}
	});

	/** What is left at each point on the way of a setup on a server with no runner. */
	const way = (facts: Facts, pull: string) => {
		const given: Given = { server: OWN, bareMetal: undefined };
		const at = (more: Facts) => handOf({ ...facts, ...more }, given);
		const titled = (more: Facts) => at(more).map(({ title }) => title);
		const compared: Facts = { check: "not compared" };
		return {
			start: titled({}),
			running: titled({ pull: "arriving" }),
			// The pull request's job failed, or its first request was refused.
			failed: titled({ pull: "failed" }),
			fixed: [
				textOf(at({ pull: "failed" }), pull),
				textOf(at({ base: "refused" }), pull),
			],
			merge: at({ ...compared, base: "after the merge" }),
			// The base branch's own job failed after the merge, and then the fix ran.
			broken: titled({ ...compared, base: "just failed" }),
			// The fix runs, and the pull request before it ran before the base branch did.
			fixing: titled({ base: "just failed", pull: "running" }),
			repaired: titled({ ...compared, base: "no results", pull: "just done" }),
			next: at({ ...compared, base: "just done" }),
			// Nobody saw a run of the pull request that was merged.
			unseen: titled({ base: "just done" }),
			nextRuns: titled({ base: "done", pull: "arriving" }),
			nextRunsLonger: titled({ base: "just done", pull: "running" }),
			checked: titled({ base: "done", check: "done" }),
		};
	};
	const check = (open: string) => `git switch main
git pull --ff-only
git switch --create bencher-check-42
git commit --allow-empty --message "Check the benchmarks"
git push --set-upstream origin bencher-check-42
${open}`;

	// Kills a setup on a server with no runner that ends in the first pull
	// request, whose job has no baseline to compare with.
	test("another host merges in the person's own checkout", () => {
		const facts: Facts = {
			...OTHER,
			base: "after the merge",
			check: "not compared",
		};
		expect(textOf(handOf(facts), "Merge #42")).toBe(
			"git switch main\ngit pull --ff-only\ngit merge bencher\ngit push",
		);
		const setup = setupOf(facts);
		const given = { server: CLOUD, project: "widgets", bareMetal: CLOUD_METAL };
		for (const branch of ["a;b", "--abort"]) {
			const unsafe: SetupSteps = {
				...setup,
				steps: setup.steps.map(({ run, ...step }) => ({
					...step,
					...(run ? { run: { ...run, branch } } : {}),
				})),
			};
			expect(
				textOf(blocksOf(unsafe, kindOf(unsafe, given)), "Merge #42"),
				branch,
			).toContain("git merge <pull request branch>\n");
		}
	});

	test("with no runner, the merge makes the baseline, and the next pull request is checked", () => {
		for (const { facts, files, request, merge, open } of [
			{
				facts: WITH_KEY,
				files: [
					".github/workflows/base_benchmarks.yml",
					".github/workflows/pr_benchmarks.yml",
				],
				request: "Pull request",
				merge: "gh pr merge 42",
				open: "gh pr create --fill",
			},
			{
				facts: { ...GITLAB, key: "created" } as Facts,
				files: [".gitlab-ci.yml"],
				request: "Merge request",
				merge: "glab mr merge 42 --yes",
				open: "glab mr create --fill --yes",
			},
		]) {
			const left = way(facts, request);
			const setup = [...files, request];
			expect(left.start).toEqual(setup);
			expect(left.running).toEqual([]);
			expect(left.failed).toEqual(setup);
			for (const text of left.fixed) {
				expect(text).toBe(
					`git add ${files.join(" ")}\ngit commit --message "Fix the benchmark job"\ngit push`,
				);
			}
			expect(left.merge).toEqual([
				{ title: "Merge #42", text: merge, isForAll: true },
			]);
			expect(left.broken).toEqual(["After #42 is merged", ...setup]);
			expect(left.fixing).toEqual([]);
			expect(left.repaired).toEqual(["Merge #42"]);
			expect(left.next).toEqual([
				{
					title: `Next ${request.toLowerCase()}`,
					text: check(open),
					isForAll: true,
				},
			]);
			expect(left.unseen).toEqual([`Next ${request.toLowerCase()}`]);
			expect(left.nextRuns).toEqual([]);
			expect(left.nextRunsLonger).toEqual([]);
			expect(left.checked).toEqual([]);
		}
	});

	/** The steps once the pull request `number` ran, or once nobody saw one, and then the base branch at `hash`. */
	const ranAt = (
		facts: Facts,
		{ number, hash }: { number?: number; hash: string },
	): SetupSteps => {
		const setup = setupOf(facts);
		return {
			...setup,
			steps: setup.steps.map((step) =>
				step.step === "baseline" && step.run
					? { ...step, run: { ...step.run, hash } }
					: step.step === "pull_request" && step.run && number !== undefined
						? { ...step, run: { ...step.run, pull_request: number } }
						: step,
			),
		};
	};
	/** The branch that a setup's commands make, which they also push. */
	const madeIn = (setup: SetupSteps, bareMetal?: JsonSetupBareMetal) => {
		const text = blocksOf(
			setup,
			kindOf(setup, { server: OWN, project: "widgets", bareMetal }),
		)
			.map(({ text }) => text)
			.join("\n");
		const [, made] = /git switch --create (\S+)/.exec(text) ?? [];
		expect(text).toContain(`git push --set-upstream origin ${made}\n`);
		return made;
	};

	// Kills a second pull request of a kind whose branch the first one left behind.
	test("each pull request has a branch of its own", () => {
		const done: Facts = { ...WITH_KEY, check: "not compared" };
		const failed: Facts = { ...done, base: "just failed" };
		const first = "3f1c2ab0".padEnd(40, "0");
		const second = "77ab01c0".padEnd(40, "0");
		expect([
			madeIn(ranAt(failed, { number: 21, hash: first })),
			madeIn(ranAt(failed, { number: 22, hash: second })),
		]).toEqual(["bencher-fix-3f1c2ab", "bencher-fix-77ab01c"]);
		// A pull request of which nobody saw a run, as that of a fork.
		const unseen: Facts = { ...failed, check: "todo" };
		expect([
			madeIn(ranAt(unseen, { hash: first })),
			madeIn(ranAt(unseen, { hash: second })),
		]).toEqual(["bencher-fix-3f1c2ab", "bencher-fix-77ab01c"]);
		// The job of the base branch was refused before it had a run.
		const refused: Facts = { ...done, base: "refused" };
		expect(madeIn(ranAt(refused, { number: 21, hash: first }))).toBe(
			"bencher-fix-21",
		);
		const next: Facts = { ...done, base: "just done" };
		expect([
			madeIn(ranAt(next, { number: 21, hash: first })),
			madeIn(ranAt(next, { number: 22, hash: first })),
			madeIn(ranAt({ ...next, check: "todo" }, { hash: first })),
		]).toEqual([
			"bencher-check-21",
			"bencher-check-22",
			"bencher-check-3f1c2ab",
		]);
		for (const [change, name] of [
			["detach", "bencher-detached"],
			["drop_key", "bencher-no-key"],
		] as const) {
			const late: Facts = { base: "done", check: "done", change };
			for (const number of [21, 22]) {
				expect(madeIn(ranAt(late, { number, hash: first }), OWN_METAL)).toBe(
					`${name}-${number}`,
				);
			}
		}
	});

	// Kills a person who works from a fork and is sent in a circle, whose next pull request
	// has no workflow that runs for a fork, and what GitHub refuses without push access.
	test("without push access, what needs it is somebody else's, and the rest comes from the fork", () => {
		const given = NO_RUNNER;
		const files = [
			".github/workflows/base_benchmarks.yml",
			".github/workflows/pr_benchmarks.yml",
			".github/workflows/fork_pr_benchmarks_run.yml",
			".github/workflows/fork_pr_benchmarks_track.yml",
		];
		const fork: Facts = {
			link: undefined,
			push: false,
			pull: "fork",
			check: "fork",
		};
		const theirs = (title: string, text = "") => ({
			title,
			text,
			needsPush: true,
		});
		const start = handOf(fork, given);
		expect(start.slice(0, -1).map(({ title }) => title)).toEqual([
			...files,
			"Pull request",
		]);
		expect(textOf(start, "Pull request")).toContain(
			`\ngit add ${files.join(" ")}\n`,
		);
		// The workflows for a fork run once they are merged, so the next pull request is checked.
		const NOTE = {
			title: "Next pull request",
			text: "The next pull request from your fork is checked.",
			isNote: true,
			isForAll: true,
		};
		expect(start.at(-1)).toEqual(NOTE);
		expect(titles({ ...fork, key: "created" }, given)).toEqual([
			...files,
			"Pull request",
			"Next pull request",
		]);
		// With a runner, the page does not learn of the merge.
		const onMetal = handOf({ ...fork, base: "done" });
		expect(onMetal.at(-1)).toEqual(NOTE);
		expect(
			onMetal.filter(({ isFile }) => isFile).map(({ title }) => title),
		).toEqual([
			...IMAGE,
			BASE,
			PULL,
			".github/workflows/fork_pr_bare_metal_build.yml",
			".github/workflows/fork_pr_bare_metal_track.yml",
		]);
		// Kills a workflow for forks that somebody who can push does not need.
		for (const push of [true, undefined]) {
			for (const each of [given, {}]) {
				expect(titles({ ...fork, push }, each).join()).not.toContain("fork_");
			}
		}
		// Kills a pull request of the repository's own that is measured 2 times.
		expect(
			textOf(start, ".github/workflows/fork_pr_benchmarks_run.yml"),
		).toContain(
			"    name: Run Fork PR Benchmarks\n    if: github.event.pull_request.head.repo.full_name != github.repository\n",
		);
		// Another person's has failed, whose next commit is checked.
		expect(titles({ ...fork, base: "done", pull: "failed" })).not.toContain(
			"Next pull request",
		);
		// Its merge made the baseline, and a link changes nothing for the fork.
		for (const link of [undefined, "needs push", "linked"] as const) {
			expect(handOf({ ...fork, link, base: "just done" }, given)).toEqual([
				{
					title: "Next pull request",
					text: `git switch main
git pull --ff-only
git switch --create bencher-check-3f1c2ab
git commit --allow-empty --message "Check the benchmarks"
gh repo fork --remote
git push --set-upstream origin bencher-check-3f1c2ab
gh pr create --fill`,
					isForAll: true,
				},
			]);
		}
		// The job of the base branch failed, and a fix can come from the fork.
		const broken = handOf({ ...fork, base: "just failed" }, given);
		expect(broken.map(({ title }) => title)).toEqual([
			"After the pull request is merged",
			...files,
			"Pull request",
		]);
		expect(broken.some(({ needsPush }) => needsPush)).toBe(false);
		expect(textOf(broken, "Pull request")).toContain(
			"\ngh repo fork --remote\ngit push --set-upstream origin bencher-fix-3f1c2ab\n",
		);
		// Somebody who can push opened another one.
		const compared: Facts = { ...fork, pull: "done", check: "not compared" };
		expect(handOf({ ...compared, base: "after the merge" }, given)).toEqual([
			{ ...theirs("Merge #42"), isForAll: true },
		]);
		expect(titles({ ...fork, pull: "running", check: "todo" }, given)).toEqual(
			[],
		);
		expect(
			handOf({
				...fork,
				...{ base: "done", pull: "done", check: "done" },
				key: "used",
				link: "just linked",
			}),
		).toEqual([
			{
				...theirs("After the merge", "gh secret delete BENCHER_API_KEY"),
				isForAll: true,
			},
		]);
		// The jobs of the docs on GitLab leave a fork out.
		const lab: Facts = { ...GITLAB, key: "created", push: false };
		expect(handOf(lab).at(-1)).toEqual({
			...theirs("Next merge request"),
			isForAll: true,
		});
		// Nobody knows whether this person can push, as on GitLab.
		expect(titles({ link: undefined, base: "just done" }, given)).toEqual([
			"Next pull request",
		]);
		expect(
			handOf({ link: undefined, base: "just done" }, given)[0]?.needsPush,
		).toBeUndefined();
	});

	// Kills a pull request that was compared with nothing and a page that says no
	// more, and the same words while its run or the next step says what comes.
	test("only a pull request that ran after its baseline did not fit it", () => {
		const unfit = (facts: Facts, bareMetal?: JsonSetupBareMetal) => {
			const setup = setupOf(facts);
			return isUnfit(
				setup,
				kindOf(setup, { server: OWN, project: "widgets", bareMetal }),
			);
		};
		const compared: Facts = { check: "not compared" };
		for (const metal of [OWN_METAL, undefined]) {
			expect(unfit({ ...compared, base: "done" }, metal)).toBe(true);
			for (const facts of [
				{ ...compared, base: "just done" },
				{ ...compared, base: "after the merge" },
				{ base: "done", pull: "running" },
				{ base: "done", pull: "failed" },
				{ base: "done", check: "done" },
			] satisfies Facts[]) {
				expect(unfit(facts, metal), JSON.stringify(facts)).toBe(false);
			}
		}
	});

	test("GitLab has 1 file and a merge request, and another host the 2 jobs", () => {
		expect(titles({ ...GITLAB, key: "created" })).toEqual([
			...START,
			".gitlab-ci.yml",
			"Merge request",
		]);
		// Kills GitHub's own command for a person who cannot push to a project on GitLab.
		const fork = handOf({ ...GITLAB, key: "created", push: false });
		expect(textOf(fork, "Merge request")).not.toContain("gh ");
		expect(titles(OTHER)).toEqual([
			...START,
			"Secret name",
			"Base branch job",
			"Forks",
			"Pull request job",
			"Pull request",
		]);
	});

	// Kills a job with the key that a CI runs for a fork or for the default branch, and a
	// placeholder that a shell reads as a file.
	test("another host's pull request job says who it runs for", () => {
		for (const bareMetal of [CLOUD_METAL, undefined]) {
			const blocks = handOf(OTHER, { bareMetal });
			const job = blocks.findIndex(({ title }) => title === "Pull request job");
			expect(blocks[job - 1]).toEqual({
				title: "Forks",
				text: "Run this job only for pull requests from a branch of this repository, except the default branch. Never run it for a fork, whose code could read the key.",
				isNote: true,
			});
			expect(blocks[job]?.text).toContain(
				'  --branch "<pull request branch>" \\\n',
			);
		}
	});

	// Kills a page that a state of the API breaks.
	test("every state has its blocks", () => {
		for (const [name, { facts }] of Object.entries(STATES)) {
			for (const block of handOf(facts)) {
				expect(block.title, name).not.toBe("");
				expect(block.text.trim(), name).toBe(block.text);
			}
		}
	});
});

test("each file is where its docs' page puts it", () => {
	const setup = setupOf({});
	const given = { server: CLOUD, project: "widgets", bareMetal: CLOUD_METAL };
	expect(filesOf(kindOf(setup, given)).map(({ path }) => path)).toEqual([
		BASE,
		PULL,
	]);
});

// Kills a harness that the docs have and the list does not, and a link to no page.
test("the harnesses are those of the docs, in their order", () => {
	expect(HARNESSES.map(({ href }) => href)).toEqual(
		orderedHarnesses().map((harness) => harnessHref(harness)),
	);
	expect(HARNESSES.map(({ label }) => label)).toEqual(
		orderedHarnesses().map(
			(harness) => `${harness.family_name} · ${harness.name}`,
		),
	);
	expect(HARNESSES.map(({ href }) => href)).toContain(CRITERION);
});
