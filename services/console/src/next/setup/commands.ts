import baseFile from "../../chunks/docs-how-to/github-actions/base-branch-code.mdx?raw";
import baseImageFile from "../../chunks/docs-how-to/github-actions/base-branch-on-bare-metal-code.mdx?raw";
import pullFile from "../../chunks/docs-how-to/github-actions/pull-requests-code.mdx?raw";
import forkBuildFile from "../../chunks/docs-how-to/github-actions/pull-requests-fork-bare-metal-build-code.mdx?raw";
import forkImageFile from "../../chunks/docs-how-to/github-actions/pull-requests-fork-bare-metal-track-code.mdx?raw";
import forkRunFile from "../../chunks/docs-how-to/github-actions/pull-requests-fork-run-code.mdx?raw";
import forkTrackFile from "../../chunks/docs-how-to/github-actions/pull-requests-fork-track-code.mdx?raw";
import pullImageFile from "../../chunks/docs-how-to/github-actions/pull-requests-on-bare-metal-submit-code.mdx?raw";
import mergeFile from "../../chunks/docs-how-to/gitlab-ci-cd/merge-requests-code.mdx?raw";
import targetFile from "../../chunks/docs-how-to/gitlab-ci-cd/target-branch-code.mdx?raw";
import ignoreFile from "../../chunks/docs-explanation/images/dockerignore.mdx?raw";
import dockerFile from "../../chunks/docs-explanation/images/small-dockerfile.mdx?raw";
import type { JsonSetupBareMetal } from "../../types/bencher";
import type { SetupSteps } from "./query";

// The page has this too, in a module that would leave its file if this one shared it.
const KEY_NAME = "BENCHER_API_KEY";

/** What a person copies: commands for their terminal, or a file whose title is its path. */
export interface HandBlock {
	title: string;
	text: string;
	isFile?: boolean;
	/** Whether it is the same for every harness. */
	isForAll?: boolean;
	/** Whether it needs somebody else, who can push. Its text then names what it is about, if anything. */
	needsPush?: boolean;
	/** Whether its text only says something, and is nothing to copy. */
	isNote?: boolean;
}

export interface HandServer {
	/** The API's URL, unless it is Bencher Cloud's, where the CLI goes by itself. */
	api: string | undefined;
	/** The commands that install the CLI. */
	install: string;
}

/** What the commands and the files of a setup depend on. */
export interface Kind {
	server: HandServer;
	/** The project's slug. */
	project: string;
	/** The repository's default branch, if anybody knows it. */
	branch: string | undefined;
	provider: SetupSteps["provider"];
	/** What a run on bare metal needs. A server with no runner for one has none. */
	bareMetal: JsonSetupBareMetal | undefined;
	/** Whether the person who set it up can push to the repository, and does not work from a fork. */
	pushes: boolean;
	/** Whether CI signs in with the setup's key. */
	usesKey: boolean;
	/** Whether Bencher posts the results of a job itself, so that CI need not wait for them. */
	detaches: boolean;
}

interface Sample {
	path: string;
	text: string;
}

/** A file of the docs, as its page shows it. */
const sampleOf = (chunk: string): Sample => {
	const [, path, text] =
		/```\w+ title="([^"]+)"\n([\s\S]*?)\n```/.exec(chunk) ?? [];
	if (path === undefined || text === undefined) {
		throw new Error("The chunk has no file");
	}
	return { path, text };
};

type Change = readonly [old: string, now: string];
/** Make each change of a sample. One that finds nothing stops the tests, so a sample that moved on is seen. */
export const edit = (text: string, changes: readonly Change[]) =>
	changes.reduce((text, [old, now]) => {
		if (!text.includes(old)) {
			throw new Error(`The sample no longer has: ${old}`);
		}
		return text.replaceAll(old, () => now);
	}, text);

const BASE = sampleOf(baseFile);
const PULL = sampleOf(pullFile);
const BASE_IMAGE = sampleOf(baseImageFile);
const PULL_IMAGE = sampleOf(pullImageFile);
const FORK_RUN = sampleOf(forkRunFile);
const FORK_TRACK = sampleOf(forkTrackFile);
const FORK_BUILD = sampleOf(forkBuildFile);
const FORK_IMAGE = sampleOf(forkImageFile);
const TARGET = sampleOf(targetFile);
const MERGE = sampleOf(mergeFile);
const DOCKERFILE = sampleOf(dockerFile);
/** It leaves out `.git`, `target`, `.env` files, and `.npmrc`, and no other file that holds a secret. */
const DOCKERIGNORE = sampleOf(ignoreFile);

/** The project and the registry of the docs' samples. */
const SLUG = "project-abc4567-wxyz123456789";
const REGISTRY = "registry.bencher.dev";
const KEY = `'\${{ secrets.${KEY_NAME} }}'`;

/**
 * The branch as a shell, a workflow, and a GitLab rule all read it unquoted. Any
 * other name can hold a command or be an option, so the person puts it in.
 */
const nameOf = (branch: string | undefined, unknown: string) =>
	branch !== undefined && /^(?!-)[\p{L}\p{N}_./-]+$/u.test(branch)
		? branch
		: unknown;
const branchOf = ({ branch }: Kind) => nameOf(branch, "<base branch>");
/** A branch in YAML, quoted where it would be another kind of value, such as `1.0`. */
const yamlOf = (branch: string) =>
	/^(?:true|false|null|yes|no|on|off|y|n)$|^[^a-z]/i.test(branch)
		? `"${branch}"`
		: branch;

const hostFlag = ({ server: { api } }: Kind) =>
	api === undefined ? [] : [`--host ${api}`];
const dockerLogin = (kind: Kind, key: string | undefined) =>
	[
		`bencher auth docker --project ${kind.project}`,
		...hostFlag(kind),
		...(key === undefined ? [] : [`--key ${key}`]),
	].join(" ");
/** The project, the server, and a key if there is one, after the run's own indent. */
const projectChange = (kind: Kind, indent: string, key?: string): Change => [
	`${indent}--project ${SLUG} \\\n`,
	[
		`--project ${kind.project}`,
		...hostFlag(kind),
		...(key === undefined ? [] : [`--key ${key}`]),
	]
		.map((flag) => `${indent}${flag} \\\n`)
		.join(""),
];

/** The indent of a command in a workflow. */
const RUN = " ".repeat(10);

/** What a job that waits for its results posts itself, and Bencher posts for one that does not. */
const waitChanges = (sample: Sample): Change[] => {
	const token = "      id-token: write\n";
	const checks = `${token}      checks: write\n`;
	const waits: Change = [`${RUN}--detach \\\n`, ""];
	return sample === PULL_IMAGE
		? [
				waits,
				[token, `${checks}      pull-requests: write\n`],
				[`${RUN}--adapter `, `${RUN}--error-on-alert \\\n${RUN}--adapter `],
				[
					"      # A detached run still needs `--github-actions`: without it, Bencher posts\n      # no GitHub Check and no comment.\n",
					"",
				],
			]
		: [waits, [token, checks]];
};

/** The branch of a workflow for each push to it. */
const baseChanges = (kind: Kind): Change[] => [
	["    branches: main\n", `    branches: ${yamlOf(branchOf(kind))}\n`],
	["--branch main ", `--branch ${branchOf(kind)} `],
];

/**
 * A workflow of the docs for this setup. In the docs, the job that sends the
 * results signs in with GitHub's own token. One with the setup's key gets that
 * in its place.
 */
const workflowOf = (sample: Sample, kind: Kind): Sample => {
	const { bareMetal, detaches, project, usesKey } = kind;
	const key = usesKey ? KEY : undefined;
	const changes = [projectChange(kind, RUN, key)];
	if (sample === BASE || sample === BASE_IMAGE) {
		changes.push(...baseChanges(kind));
	}
	if (!detaches && (sample === BASE_IMAGE || sample === PULL_IMAGE)) {
		changes.push(...waitChanges(sample));
	}
	if (usesKey) {
		changes.push(["      id-token: write\n", ""]);
		if (sample === BASE || sample === PULL) {
			changes.push([SIGNS_IN, ""]);
		}
	}
	if (sample === PULL_IMAGE) {
		changes.push([OWN_SLUG, ""]);
	}
	if (bareMetal) {
		changes.push(
			[
				`${RUN}bencher auth docker --project ${SLUG}\n`,
				`${RUN}${dockerLogin(kind, key)}\n`,
			],
			[`${REGISTRY}/`, `${bareMetal.registry}/`],
			[SLUG, project],
		);
	}
	return { path: sample.path, text: edit(sample.text, changes) };
};
const OWN_SLUG =
	"      # Use your own Project's slug in all 4 places, whatever its form, such as `my-project`.\n";
const SIGNS_IN =
	"    # `id-token: write` signs this job in to Bencher, so it runs none of your code.\n";

/**
 * The 2 workflows for the pull requests from forks. The first one runs in the
 * fork's own pull request with nothing of the setup, and only for a fork: the
 * repository's own pull requests have a workflow.
 */
const forkFiles = (kind: Kind): Sample[] => {
	const [run, track] = kind.bareMetal
		? [FORK_BUILD, FORK_IMAGE]
		: [FORK_RUN, FORK_TRACK];
	const name = "    name: Run Fork PR Benchmarks\n";
	return [
		run === FORK_RUN
			? {
					...run,
					text: edit(run.text, [
						[
							name,
							`${name}    if: github.event.pull_request.head.repo.full_name != github.repository\n`,
						],
					]),
				}
			: run,
		workflowOf(track, kind),
	];
};

/** How the docs' jobs of GitLab install the CLI. */
const SAMPLE_INSTALL =
	/ {2}before_script:\n((?: {4}- .*\n)+)/.exec(TARGET.text)?.[1] ?? "";
/** The 2 jobs of GitLab CI/CD, which run an image on bare metal or the benchmarks in the job itself. */
const gitlabFile = (kind: Kind): Sample => {
	const { bareMetal, project, server } = kind;
	const install = server.install
		.split("\n")
		.map((line) => `    - ${line}\n`)
		.join("");
	const branch = branchOf(kind);
	const target: Change[] = [
		['$CI_COMMIT_BRANCH == "main"', `$CI_COMMIT_BRANCH == "${branch}"`],
		["--branch main ", `--branch ${branch} `],
	];
	if (bareMetal === undefined) {
		const own: Change[] = [
			[SAMPLE_INSTALL, install],
			projectChange(kind, "      "),
		];
		return {
			path: TARGET.path,
			text: `${edit(TARGET.text, [...own, ...target])}\n\n${edit(MERGE.text, own)}`,
		};
	}
	const own: Change[] = [
		[
			`  image: rust:1-bookworm\n  before_script:\n${SAMPLE_INSTALL}`,
			"  extends: .bencher\n",
		],
		["      --testbed rust:1-bookworm \\\n", ""],
		['"cargo bench"', '--image "$IMAGE"'],
		projectChange(kind, "      "),
	];
	const image = `${bareMetal.registry}/$IMAGE`;
	return {
		path: TARGET.path,
		text: `.bencher:
  image: debian:bookworm-slim
  services: ["docker:28-dind"]
  variables:
    DOCKER_HOST: tcp://docker:2376
    DOCKER_TLS_CERTDIR: /certs
    DOCKER_TLS_VERIFY: "1"
    DOCKER_CERT_PATH: /certs/client
  before_script:
    - apt-get update && apt-get install --yes ca-certificates curl docker.io
${install}    - export IMAGE="${project}:$CI_COMMIT_SHA"
    - ${dockerLogin(kind, `"$${KEY_NAME}"`)}
    - docker build --tag "${image}" .
    - docker push "${image}"

${edit(TARGET.text, [...own, ...target])}

${edit(MERGE.text, [
	...own,
	[
		"    # Alerts at 0.20: this runner is shared. On Bare Metal, use 0.05.\n",
		"",
	],
	["--threshold-upper-boundary 0.20", "--threshold-upper-boundary 0.05"],
])}`,
	};
};
/** The files of the repository's CI. Nobody knows those of a host that is neither GitHub nor GitLab. */
export const filesOf = (kind: Kind): Sample[] => {
	const { bareMetal, pushes } = kind;
	switch (kind.provider) {
		case "github":
			return [
				...(bareMetal ? [BASE_IMAGE, PULL_IMAGE] : [BASE, PULL]).map((sample) =>
					workflowOf(sample, kind),
				),
				...(pushes ? [] : forkFiles(kind)),
			];
		case "gitlab":
			return [gitlabFile(kind)];
		case "other":
			return [];
	}
};

/** The flags of a sample's `bencher run` that are the same wherever it runs. */
const flagsOf = ({ text }: Sample) =>
	[...text.matchAll(/^ +(--(?:threshold-|adapter)\S* \S+)/gm)].map(
		([, flag = ""]) => flag,
	);
const command = (lines: readonly string[]) => lines.join(" \\\n  ");

/**
 * What gives the checked out commit an image in the project's registry. It goes on
 * with the run, so that nothing is pushed or run where Docker is not signed in.
 */
const pushImage = (
	kind: Kind,
	{ registry, platform }: JsonSetupBareMetal,
	key?: string,
) => `export IMAGE="${kind.project}:$(git rev-parse HEAD)"
docker build --platform ${platform} --tag "${registry}/$IMAGE" .
${dockerLogin(kind, key)} &&
docker push "${registry}/$IMAGE" &&`;

/** The run of the base branch from the person's own checkout, as its workflow does it. */
const baselineOf = (kind: Kind, bareMetal: JsonSetupBareMetal) =>
	`${switchTo(kind)}
${pushImage(kind, bareMetal)}
${command([
	"bencher run",
	`--project ${kind.project}`,
	...hostFlag(kind),
	`--branch ${branchOf(kind)}`,
	'--hash "$(git rev-parse HEAD)"',
	...flagsOf(BASE_IMAGE),
	'--image "$IMAGE"',
])}`;
const switchTo = (kind: Kind) =>
	`git switch ${branchOf(kind)}\ngit pull --ff-only`;

/** The 2 jobs of a CI provider whose files nobody knows. */
const jobsOf = (kind: Kind): HandBlock[] => {
	const { bareMetal, project } = kind;
	const key = `"$${KEY_NAME}"`;
	const branch = branchOf(kind);
	const job = (own: readonly string[], sample: Sample) =>
		[
			...(bareMetal ? [pushImage(kind, bareMetal, key)] : []),
			command([
				"bencher run",
				`--project ${project}`,
				...hostFlag(kind),
				`--key ${key}`,
				...own,
				...(bareMetal ? [] : ["--testbed ci-runner"]),
				...flagsOf(sample),
				...(sample === PULL || sample === PULL_IMAGE
					? ["--error-on-alert"]
					: []),
				bareMetal ? '--image "$IMAGE"' : '"cargo bench"',
			]),
		].join("\n");
	const hash = '--hash "$(git rev-parse HEAD)"';
	return [
		{ title: "Secret name", text: KEY_NAME },
		{
			title: "Base branch job",
			text: job([`--branch ${branch}`, hash], bareMetal ? BASE_IMAGE : BASE),
		},
		{
			title: "Forks",
			text: "Run this job only for pull requests from a branch of this repository, except the default branch. Never run it for a fork, whose code could read the key.",
			isNote: true,
		},
		{
			title: "Pull request job",
			text: job(
				[
					'--branch "<pull request branch>"',
					hash,
					`--start-point ${branch}`,
					"--start-point-reset",
				],
				bareMetal ? PULL_IMAGE : PULL,
			),
		},
	];
};

const commitOf = (files: readonly string[], message: string) =>
	`git add ${files.join(" ")}\ngit commit --message "${message}"`;
const OPEN: Record<Kind["provider"], string> = {
	github: "\ngh pr create --fill",
	gitlab: "\nglab mr create --fill --yes",
	other: "",
};
const propose = (
	kind: Kind,
	files: readonly string[],
	message: string,
	branch: string,
) => `${commitOf(files, message)}
${push(kind, branch)}`;
/** Without push access, `gh repo fork` first makes `origin` the person's fork, and leaves one that is. */
const push = ({ provider, pushes }: Kind, branch: string) =>
	`${pushes || provider !== "github" ? "" : "gh repo fork --remote\n"}git push --set-upstream origin ${branch}${OPEN[provider]}`;

/** Merge a pull request. `gh` asks how, since a repository can allow only some ways. */
const mergeOf = (kind: Kind, number: number, branch: string | undefined) => {
	switch (kind.provider) {
		case "github":
			return `gh pr merge ${number}`;
		case "gitlab":
			return `glab mr merge ${number} --yes`;
		case "other":
			return `${switchTo(kind)}\ngit merge ${nameOf(branch, "<pull request branch>")}\ngit push`;
	}
};

/** Whether the setup still has a key, although CI signs in without one. */
const isKeyLeft = ({ key, ci }: SetupSteps) =>
	key !== undefined && ci.access === "granted";

/** Whether the workflows need the setup's key. */
const usesKey = ({ ci, key, steps }: SetupSteps) => {
	switch (ci.access) {
		case "key":
			return true;
		case "granted":
			return false;
		case "none":
			// A key that nothing has used yet was made because the access ended.
			return (
				key !== undefined &&
				(steps.some(({ reason }) => reason === "created") ||
					!steps.some(({ step }) => step === "ci_access"))
			);
	}
};

/** What a setup by hand depends on, from what the API says of it. */
export const kindOf = (
	setup: SetupSteps,
	{
		server,
		project,
		bareMetal,
	}: Pick<Kind, "server" | "project" | "bareMetal">,
): Kind => ({
	server,
	project,
	bareMetal,
	branch: setup.default_branch,
	provider: setup.provider,
	pushes: setup.push !== false,
	usesKey: usesKey(setup),
	detaches: setup.ci.job === "detach",
});

type Step = SetupSteps["steps"][number];
const isAfter = (step: Step | undefined, other: Step | undefined) =>
	step?.time !== undefined &&
	other?.time !== undefined &&
	Date.parse(step.time) > Date.parse(other.time);

/** What is left for the person to do, from how far the runs of their CI have come. */
const leftOf = (setup: SetupSteps, { bareMetal }: Kind) => {
	const stepOf = (name: Step["step"]) =>
		setup.steps.find(({ step }) => step === name);
	const baseline = stepOf("baseline");
	const pull = stepOf("pull_request");
	const isPullRunning = pull?.state === "active" && pull.run !== undefined;
	const isPullDone = pull?.state === "done";
	const isBaselineFailed = baseline?.state === "failed";
	/** Whether the newest run of a pull request came after that of the base branch. */
	const isPullNewer = isAfter(pull, baseline);
	/** On a server with no runner only the workflow of the base branch makes the baseline, so its files are merged. */
	const isMerged =
		bareMetal === undefined &&
		(baseline?.state === "done" ||
			(isBaselineFailed && (isPullDone || baseline.run !== undefined)));
	const hasNoBaseRun =
		baseline?.state === "active" && baseline.run === undefined;
	const comesWithMerge =
		bareMetal === undefined || baseline?.reason === "in_pull_request";
	const isOver = setup.checked !== undefined;
	return {
		pull,
		/** The commit of the base branch's run. */
		base: baseline?.run?.hash,
		isPullRunning,
		isPullDone,
		/** The base branch has no run yet that counts, and the person makes it. */
		baseline:
			bareMetal !== undefined &&
			(isBaselineFailed || (hasNoBaseRun && !comesWithMerge)),
		/** The pull request that adds the files. */
		setup: !(isPullRunning || isPullDone) && (!isMerged || isPullNewer),
		/** Its branch is on the host already. */
		isPushed:
			pull?.state === "failed" || (bareMetal === undefined && isBaselineFailed),
		/** The merge of a pull request, which brings the base branch its next run. */
		merge:
			!isOver &&
			isPullDone &&
			((hasNoBaseRun && comesWithMerge) ||
				(isMerged && isBaselineFailed && isPullNewer)),
		/** A change of the files that are merged, whose run on the base branch failed. */
		fix: isMerged && isBaselineFailed && !isPullRunning && !isPullNewer,
		/** Another pull request, since the baseline is newer than any run of one. */
		next:
			!isOver &&
			baseline?.state === "done" &&
			!isPullRunning &&
			!isPullNewer &&
			(isPullDone || isMerged),
		/** The newest pull request ran after the baseline, and nothing of it was compared. */
		isUnfit: !isOver && baseline?.state === "done" && isPullDone && isPullNewer,
	};
};
/** Whether the newest pull request ran with other flags than its baseline needs. */
export const isUnfit = (setup: SetupSteps, kind: Kind) =>
	leftOf(setup, kind).isUnfit;

/** The commands and the files of the steps that are left, in the order that a person does them. */
export const blocksOf = (setup: SetupSteps, kind: Kind): HandBlock[] => {
	const { bareMetal, provider, pushes } = kind;
	const left = leftOf(setup, kind);
	const { pull, isPullDone, isPullRunning, base } = left;
	const number = pull?.run?.pull_request;
	const request = provider === "gitlab" ? "Merge request" : "Pull request";
	const isOther = provider === "other";
	const files = filesOf(kind).map(fileOf);
	const image = bareMetal ? [DOCKERFILE, DOCKERIGNORE].map(fileOf) : [];
	const jobs = isOther ? jobsOf(kind) : files;
	const paths = (blocks: readonly HandBlock[]) => [
		...blocks.map(({ title }) => title),
		...(isOther ? ["<CI file>"] : []),
	];

	const blocks: HandBlock[] = [];
	// The pull request adds the image's files too, so they stay until it runs.
	if (left.baseline || left.setup) {
		blocks.push(...image);
	}
	if (bareMetal && left.baseline) {
		blocks.push({ title: "Baseline", text: baselineOf(kind, bareMetal) });
	}
	if (left.setup) {
		const added = paths([...image, ...files]);
		blocks.push(...jobs, {
			title: request,
			text: left.isPushed
				? `${commitOf(added, FIX.message)}\ngit push`
				: `git switch --create bencher\n${propose(kind, added, "Set up Bencher", "bencher")}`,
		});
	}
	if (left.merge && number !== undefined) {
		blocks.push({
			title: `Merge #${number}`,
			...(pushes
				? { text: mergeOf(kind, number, pull?.run?.branch) }
				: { text: "", needsPush: true }),
			isForAll: true,
		});
	}
	const change = isPullDone ? setup.change : undefined;
	const later = change ? LATE[change] : left.fix ? FIX : undefined;
	if (later) {
		// A fix is of the commit whose job failed, also when nobody saw the pull request that brought it.
		const branch = branchAfter(
			later.branch,
			later === FIX ? (base ?? number) : (number ?? base),
		);
		blocks.push(
			{
				title: `After ${number === undefined ? "the pull request" : `#${number}`} is merged`,
				text: `${switchTo(kind)}\ngit switch --create ${branch}`,
			},
			...jobs,
			{
				title: request,
				text: propose(kind, paths(files), later.message, branch),
			},
		);
	}
	// On GitHub, the workflows for a fork's pull request run once they are on the base branch.
	const checksForks = pushes || provider === "github";
	const isFromFork = !pushes && left.setup && !left.isPushed;
	const next = `Next ${request.toLowerCase()}`;
	if (left.next && !later && checksForks) {
		const branch = branchAfter(NEXT.branch, number ?? base);
		blocks.push({
			title: next,
			text: `${switchTo(kind)}
git switch --create ${branch}
git commit --allow-empty --message "${NEXT.message}"
${push(kind, branch)}`,
			isForAll: true,
		});
	} else if ((left.next && !later) || isFromFork) {
		blocks.push({
			title: next,
			...(checksForks
				? {
						text: "The next pull request from your fork is checked.",
						isNote: true,
					}
				: { text: "", needsPush: true }),
			isForAll: true,
		});
	}
	// A pull request that runs still has the workflows with the key.
	if (isKeyLeft(setup) && !isPullRunning) {
		// The pull request that removed the key can be a later one than the setup's.
		const it = later
			? "this one is merged"
			: isPullDone
				? "the merge"
				: "it is merged";
		blocks.push({
			title: `After ${it}`,
			text: `gh secret delete ${KEY_NAME}`,
			...(pushes ? {} : { needsPush: true }),
			isForAll: isPullDone && later === undefined,
		});
	}
	return blocks;
};

const fileOf = ({ path, text }: Sample): HandBlock => ({
	title: path,
	text,
	isFile: true,
});
/**
 * A branch for each pull request that comes after another one, whose own can
 * still be in the person's checkout and on the host.
 */
const branchAfter = (name: string, last: number | string | undefined) =>
	last === undefined
		? name
		: `${name}-${typeof last === "string" ? last.slice(0, 7) : last}`;

/** The change that workflows of a repository still need when its link or its CI access came late. */
const LATE = {
	detach: { branch: "bencher-detached", message: "Detach the Bencher jobs" },
	drop_key: { branch: "bencher-no-key", message: "Remove the Bencher API key" },
} as const satisfies Record<
	NonNullable<SetupSteps["change"]>,
	{ branch: string; message: string }
>;
/** The change of merged files whose job on the base branch failed. */
const FIX = { branch: "bencher-fix", message: "Fix the benchmark job" };
/** A pull request that changes nothing, which its base branch is compared with. */
const NEXT = { branch: "bencher-check", message: "Check the benchmarks" };
