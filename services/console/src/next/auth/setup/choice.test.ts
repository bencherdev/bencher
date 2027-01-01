import { describe, expect, test } from "vitest";
import {
	PlanLevel,
	RepositoryVisibility,
	SetupMatch,
	SetupPrivate,
	SetupProvider,
	type SetupStepName,
	Visibility,
} from "../../../types/bencher";
import { BARE_METAL_RATE } from "../../organization/billing";
import {
	PRO,
	choiceOf,
	isGivenCi,
	madeBefore,
	pickPlan,
	pickProject,
	pickRepository,
	pickVisibility,
	planOf,
	projectGroups,
	projectLine,
	refusalOf,
	repositoryLine,
	repositoryName,
	selectionOf,
	stepsAfter,
} from "./choice";
import {
	ACME,
	ADA,
	FREE_ACME,
	FREE_ADA,
	GATEWAY,
	PARSER,
	PRO_ACME,
	PROPOSAL,
	REPOSITORY,
	SITE,
	WIDGETS,
	optionsOf,
	privateOptions,
	projectOf,
	repositoryOf,
} from "./testing";

const FORK = "https://github.com/ada/widgets";
const nothing = { repository: REPOSITORY };

describe("what Approve sends", () => {
	// Kills a page that approves something else than what the server selected.
	test("the selected choice goes back as it came", () => {
		for (const options of [optionsOf(), privateOptions()]) {
			expect(choiceOf(options, selectionOf(options))).toEqual(options.selected);
		}
		const existing = optionsOf({
			projects: [projectOf()],
			selected: { ...nothing, project: WIDGETS },
		});
		expect(choiceOf(existing, selectionOf(existing))).toEqual({
			...nothing,
			project: WIDGETS,
		});
	});

	// Kills a checkout with no remote that can never be approved, and one sent
	// with a repository that nobody named.
	test("a checkout with no remote has no repository", () => {
		const { repository: _, ...selected } = optionsOf().selected;
		const options = optionsOf({ repositories: [], selected });
		expect(choiceOf(options, selectionOf(options))).toEqual(selected);
	});

	// Kills an approval of a repository that the page cannot show.
	test("a repository that is not listed is not selected", () => {
		const options = optionsOf({
			selected: { ...optionsOf().selected, repository: FORK },
		});
		const selection = selectionOf(options);
		expect(selection.repository).toBeUndefined();
		expect(choiceOf(options, selection)).toBeUndefined();
		expect(
			choiceOf(options, pickRepository(options, selection, REPOSITORY)),
		).toMatchObject(nothing);
	});

	// Kills an approval with no project, one whose visibility nobody chose, and
	// one that is private where the organization can have no private project.
	test("nothing goes out before the choice is whole and possible", () => {
		const none = optionsOf({ selected: nothing });
		expect(choiceOf(none, selectionOf(none))).toBeUndefined();

		const unlicensed = optionsOf({
			plans: false,
			organizations: [{ ...FREE_ACME, private: SetupPrivate.Unavailable }],
			selected: { ...nothing, organization: ACME, name: "widgets" },
		});
		const selection = selectionOf(unlicensed);
		expect(choiceOf(unlicensed, selection)).toBeUndefined();
		expect(
			choiceOf(
				unlicensed,
				pickVisibility(unlicensed, selection, Visibility.Private),
			),
		).toBeUndefined();
		expect(
			choiceOf(
				unlicensed,
				pickVisibility(unlicensed, selection, Visibility.Public),
			),
		).toEqual({ ...unlicensed.selected, visibility: "public", pro: false });
	});

	// Kills a personal organization that does not exist yet sent as one, and one
	// that reads as no choice.
	test("the personal organization that the setup makes has no UUID", () => {
		const { uuid: _, slug: __, ...personal } = FREE_ADA;
		const { organization: ___, ...selected } = optionsOf().selected;
		const options = optionsOf({ organizations: [personal], selected });
		expect(choiceOf(options, selectionOf(options))).toEqual(selected);
		expect(
			projectLine(options, selectionOf(options), undefined, undefined),
		).toBe("New in Ada Park");
	});
});

describe("the two choices together", () => {
	// Kills Free that keeps a private project it cannot have.
	test("Free selects Public", () => {
		const options = privateOptions();
		const free = pickPlan(options, selectionOf(options), false);
		expect(choiceOf(options, free)).toMatchObject({
			visibility: "public",
			pro: false,
		});
	});

	// Kills Private that is sent without the plan it needs.
	test("Private selects Pro", () => {
		const options = optionsOf();
		const hidden = pickVisibility(
			options,
			selectionOf(options),
			Visibility.Private,
		);
		expect(choiceOf(options, hidden)).toMatchObject({
			visibility: "private",
			pro: true,
		});
		// Kills Pro still bought after Private alone had selected it.
		expect(
			choiceOf(options, pickVisibility(options, hidden, Visibility.Public)),
		).toMatchObject({ visibility: "public", pro: false });
	});

	// Kills a public project that cannot have Pro.
	test("Public with Pro pressed keeps both", () => {
		const options = optionsOf();
		const both = pickPlan(options, selectionOf(options), true);
		expect(choiceOf(options, both)).toMatchObject({
			visibility: "public",
			pro: true,
		});
		expect(
			choiceOf(options, pickVisibility(options, both, Visibility.Public)),
		).toMatchObject({ visibility: "public", pro: true });
	});

	// Kills a plan bought twice, by a choice recorded before somebody paid.
	test("an organization that pays by now buys nothing", () => {
		const options = privateOptions({ organizations: [PRO_ACME] });
		expect(choiceOf(options, selectionOf(options))).toMatchObject({
			visibility: "private",
			pro: false,
		});
	});

	// Kills Pro that follows a project to an organization that has a plan.
	test("Pro stays behind where nobody can buy it", () => {
		const options = optionsOf({
			organizations: [FREE_ACME, { ...PRO_ACME, uuid: ADA, name: "Ada Park" }],
		});
		const both = pickPlan(options, selectionOf(options), true);
		const moved = pickProject(options, both, {
			kind: "new",
			organization: ADA,
			name: "widgets",
		});
		expect(choiceOf(options, moved)).toMatchObject({
			organization: ADA,
			visibility: "public",
			pro: false,
		});
	});

	// Kills a recorded private project offered with no plan after its plan ended.
	test("a plan that ended is bought again", () => {
		const options = privateOptions({
			organizations: [{ ...FREE_ACME, trial: false }],
			selected: { ...privateOptions().selected, pro: false },
		});
		expect(choiceOf(options, selectionOf(options))).toMatchObject({
			visibility: "private",
			pro: true,
		});
	});
});

describe("another repository", () => {
	const options = optionsOf({
		repositories: [
			repositoryOf({ remotes: ["upstream"] }),
			repositoryOf({
				repository: FORK,
				visibility: RepositoryVisibility.Private,
				ci: false,
			}),
		],
		organizations: [FREE_ACME, { ...PRO_ACME, uuid: ADA, name: "Ada Park" }],
	});

	// Kills a private fork that stays public because its public parent was
	// proposed, and one that buys a plan where another organization has one.
	test("a private repository gets a private project where one is possible", () => {
		const fork = pickRepository(options, selectionOf(options), FORK);
		expect(choiceOf(options, fork)).toEqual({
			repository: FORK,
			organization: ADA,
			name: "widgets",
			visibility: "private",
			pro: false,
		});
		expect(
			choiceOf(options, pickRepository(options, fork, REPOSITORY)),
		).toMatchObject({ repository: REPOSITORY, visibility: "public" });
	});

	// Kills a public project for a repository that nobody has read as public.
	test("a repository of an unknown visibility gets a private project", () => {
		const unread = optionsOf({
			repositories: [
				repositoryOf(),
				repositoryOf({
					repository: FORK,
					visibility: RepositoryVisibility.Unknown,
				}),
			],
		});
		const fork = pickRepository(unread, selectionOf(unread), FORK);
		expect(choiceOf(unread, fork)).toMatchObject({
			repository: FORK,
			visibility: "private",
			pro: true,
		});
	});

	// Kills a line about CI for a repository that an approval gives none.
	test("the line about CI follows the repository", () => {
		const selection = selectionOf(options);
		expect(isGivenCi(options, selection, undefined)).toBe(true);
		expect(
			isGivenCi(options, pickRepository(options, selection, FORK), undefined),
		).toBe(false);
	});
});

describe("the repository's row", () => {
	test("GitHub's name is short, and any other host is named", () => {
		expect(repositoryName(repositoryOf())).toBe("acme/widgets");
		expect(
			repositoryName({
				repository: "https://gitlab.com/acme/tools/widgets",
				github: false,
			}),
		).toBe("gitlab.com/acme/tools/widgets");
	});

	// Kills a path that turns around or hides a part of itself, and one that is
	// written for a machine where a person can read it.
	test("a path is decoded only as far as it can be seen", () => {
		const name = (path: string) =>
			repositoryName({
				repository: `https://gitlab.com/${path}`,
				github: false,
			});
		expect(name("acme/%E3%83%AF%20x")).toBe("gitlab.com/acme/ワ x");
		for (const hidden of [
			"E2%80%AE",
			"E2%80%8B",
			"E3%85%A4",
			"E2%A0%80",
			"C2%A0",
		]) {
			expect(name(`acme/%${hidden}x`)).toBe(`gitlab.com/acme/%${hidden}x`);
		}
	});

	// Kills a claim of the caller that reads as a public repository, and a
	// private one that `gh` can read shown as unknown.
	test("only the server says public, and gh can say private", () => {
		const line = (
			visibility: RepositoryVisibility,
			claim: boolean | undefined,
			github = true,
		) =>
			repositoryLine(
				[repositoryOf({ visibility, github })],
				repositoryOf({ visibility, github }),
				{
					...PROPOSAL,
					repositories: [
						{
							repository: REPOSITORY,
							remotes: ["origin"],
							...(claim === undefined
								? {}
								: { github: { id: 1, owner_id: 2, private: claim } }),
						},
					],
				},
			);
		expect(line(RepositoryVisibility.Public, true)).toBe("public on GitHub");
		expect(line(RepositoryVisibility.Private, undefined)).toBe(
			"private on GitHub",
		);
		expect(line(RepositoryVisibility.Unknown, true)).toBe("private on GitHub");
		expect(line(RepositoryVisibility.Unknown, false)).toBe(
			"visibility unknown",
		);
		expect(line(RepositoryVisibility.Unknown, undefined, false)).toBe(
			"visibility unknown",
		);
	});

	// Kills several remotes that nobody can tell apart.
	test("one of several names its remotes", () => {
		const upstream = repositoryOf({ remotes: ["upstream", "acme"] });
		expect(
			repositoryLine(
				[upstream, repositoryOf({ repository: FORK })],
				upstream,
				PROPOSAL,
			),
		).toBe("public on GitHub · upstream, acme");
	});
});

describe("the project's row", () => {
	const others = {
		organizations: [
			{ uuid: ACME, name: "Acme", slug: "acme" },
			{ uuid: ADA, name: "Ada Park", slug: "ada-park" },
		],
		projects: [
			{ uuid: SITE, name: "site", organization: ACME },
			{ uuid: WIDGETS, name: "widgets", organization: ACME },
		],
	};
	const labels = (groups: ReturnType<typeof projectGroups>) =>
		groups.map(({ label, projects }) => [
			label,
			projects.map(({ name }) => name),
		]);

	// Kills a project that is listed twice, a stranger's project that can be
	// chosen, and a project of the person's that cannot.
	test("no access, then the new ones, then the person's other projects", () => {
		const options = optionsOf({
			organizations: [FREE_ACME, FREE_ADA],
			no_access: ["acme-widgets"],
			selected: nothing,
		});
		const groups = projectGroups(options, selectionOf(options), others);
		expect(labels(groups)).toEqual([
			["No access", ["acme-widgets"]],
			["New in Acme", ["widgets"]],
			["New in Ada Park", ["widgets"]],
			["Your projects in Acme", ["site", "widgets"]],
		]);
		expect(groups[0]?.projects[0]?.disabled).toBe(true);
		expect(selectionOf(options).project).toEqual({
			kind: "none",
			name: "acme-widgets",
		});
		expect(refusalOf(options)).toEqual({ row: "project", text: "No access" });
	});

	// Kills a new project in an organization where the person may not create one.
	test("a new project is only where the person can create it", () => {
		const options = optionsOf({
			organizations: [{ ...PRO_ACME, create: false }, FREE_ADA],
			selected: nothing,
		});
		expect(
			labels(projectGroups(options, selectionOf(options), undefined)),
		).toEqual([["New in Ada Park", ["widgets"]]]);
	});

	// Kills a project whose repository is another one, or none, listed as if it
	// were the repository's own.
	test("a project that a workflow names has its repository beside it", () => {
		const options = optionsOf({
			projects: [
				projectOf({ repository: undefined, matched: SetupMatch.Workflow }),
				projectOf({
					uuid: SITE,
					name: "site",
					repository: "https://github.com/acme/old",
					matched: SetupMatch.Workflow,
				}),
			],
			new_name: "widgets-2",
			selected: nothing,
		});
		expect(
			labels(projectGroups(options, selectionOf(options), undefined)),
		).toEqual([
			["Acme · no repository", ["widgets"]],
			["Acme · acme/old", ["site"]],
			["New in Acme", ["widgets-2"]],
		]);
		const chosen = pickProject(options, selectionOf(options), {
			kind: "project",
			uuid: SITE,
		});
		expect(projectLine(options, chosen, undefined, undefined)).toBe(
			"In Acme · acme/old",
		);
	});

	// Kills a line about CI that the page guesses for an existing project, from what
	// the server says of the repository or of the first one alone.
	test("the server says which repositories an existing project gives CI access", () => {
		const options = optionsOf({
			repositories: [
				repositoryOf(),
				repositoryOf({ repository: FORK, ci: false }),
			],
			projects: [
				projectOf({ ci_repositories: [FORK] }),
				projectOf({ uuid: GATEWAY, ci_repositories: [REPOSITORY] }),
				projectOf({ uuid: PARSER, ci_repositories: [] }),
				// A server that does not say
				projectOf({ uuid: SITE, ci_repositories: undefined }),
			],
			selected: { ...nothing, project: WIDGETS },
		});
		const given = (uuid: string) =>
			[REPOSITORY, FORK].filter((repository) => {
				const selection = pickProject(options, selectionOf(options), {
					kind: "project",
					uuid,
				});
				return isGivenCi(
					options,
					pickRepository(options, selection, repository),
					undefined,
				);
			});
		expect(given(WIDGETS)).toEqual([FORK]);
		expect(given(GATEWAY)).toEqual([REPOSITORY]);
		expect(given(PARSER)).toEqual([]);
		expect(given(SITE)).toEqual([REPOSITORY]);
	});

	// Kills a line about CI for a project that nobody has read, or that another
	// repository holds, and a holder that the row does not name.
	test("another project of the person's says who holds it, once it is read", () => {
		const of = (ci: boolean) => {
			const options = optionsOf({ repositories: [repositoryOf({ ci })] });
			const site = pickProject(options, selectionOf(options), {
				kind: "project",
				uuid: SITE,
			});
			return [options, site] as const;
		};
		const [options, site] = of(true);
		const facts = (holder?: string, repository = holder) => ({
			visibility: Visibility.Public,
			holder,
			repository,
		});
		const line = (read: ReturnType<typeof facts> | undefined) => [
			isGivenCi(options, site, read),
			projectLine(options, site, others, read),
		];
		expect(line(undefined)).toEqual([false, "In Acme"]);
		expect(line(facts())).toEqual([true, "In Acme"]);
		expect(line(facts("https://github.com/Acme/Widgets"))).toEqual([
			true,
			"In Acme",
		]);
		expect(line(facts("https://github.com/acme/site"))).toEqual([
			false,
			"In Acme · acme/site",
		]);
		// A setup for another repository moves with the approval.
		expect(line(facts(undefined, "https://github.com/acme/site"))).toEqual([
			true,
			"In Acme · acme/site",
		]);
		// Nobody holds it, and the server gives the repository no CI access.
		expect(isGivenCi(...of(false), facts())).toBe(false);
	});

	// Kills 2 organizations that nobody can tell apart, and a slug beside a name
	// that needs none.
	test("organizations that share a name have their slugs", () => {
		const twin = { ...FREE_ACME, uuid: ADA, slug: "acme-2" };
		const options = optionsOf({
			organizations: [FREE_ACME, twin, { ...FREE_ADA, uuid: SITE }],
		});
		const selection = selectionOf(options);
		expect(labels(projectGroups(options, selection, undefined))).toEqual([
			["New in Acme (acme)", ["widgets"]],
			["New in Acme (acme-2)", ["widgets"]],
			["New in Ada Park", ["widgets"]],
		]);
		expect(projectLine(options, selection, undefined, undefined)).toBe(
			"New in Acme (acme)",
		);
	});

	// Kills a refusal for a payment told as a project with the other visibility.
	test("only a refusal that names a project is about it", () => {
		const options = optionsOf({ projects: [projectOf({ slug: "widgets-2" })] });
		expect(
			madeBefore(options, "It made the public project (widgets-2). Choose it."),
		).toBe("Exists as Public in Acme");
		for (const message of [
			"Another Leader of widgets-2 has already paid",
			"It made the public project (widgets). Choose it.",
			undefined,
		]) {
			expect(madeBefore(options, message)).toBeUndefined();
		}
	});

	test("nothing selected says how many there are", () => {
		const several = (...projects: ReturnType<typeof projectOf>[]) => {
			const options = optionsOf({
				organizations: [FREE_ACME, FREE_ADA],
				projects,
				selected: nothing,
			});
			return projectLine(options, selectionOf(options), undefined, undefined);
		};
		const gateway = projectOf({ uuid: GATEWAY, name: "gateway" });
		const parser = projectOf({ uuid: PARSER, name: "parser" });
		expect(several(projectOf())).toBe("widgets in Acme, or a new one");
		expect(several(projectOf(), gateway, parser)).toBe("3 projects in Acme");
		expect(several(projectOf(), { ...gateway, organization: ADA })).toBe(
			"2 projects",
		);
	});
});

describe("the steps after the approval", () => {
	// Kills a step by another name than the setup page has, one that is lost or that the
	// page adds by itself, and one of a later server that shows as nothing.
	test("they are those that the server says", () => {
		const of = (provider: SetupProvider, steps: string[]) =>
			stepsAfter(
				optionsOf({ next: { provider, steps: steps as SetupStepName[] } }),
			);
		const all = [
			"key",
			"ci_access",
			"repository_linked",
			"baseline",
			"pull_request",
			"checked",
		];
		expect(of(SetupProvider.GitHub, all)).toEqual([
			"Key",
			"CI access",
			"Repository linked",
			"Baseline",
			"Pull request",
			"Checked",
		]);
		const few = ["baseline", "later", "pull_request"];
		expect(of(SetupProvider.GitLab, few)).toEqual([
			"Baseline",
			"Merge request",
		]);
		expect(stepsAfter(optionsOf())).toEqual([
			"Baseline",
			"Pull request",
			"Checked",
		]);
	});
});

describe("the plan's row", () => {
	test("each organization has its own", () => {
		const plan = (options: ReturnType<typeof optionsOf>) =>
			planOf(options, selectionOf(options));
		expect(plan(optionsOf())).toEqual({
			kind: "cards",
			off: false,
			trial: true,
		});
		expect(
			plan(optionsOf({ organizations: [{ ...FREE_ACME, trial: false }] })),
		).toEqual({ kind: "cards", off: false, trial: false });
		// Kills two plans to choose from for an organization that pays.
		expect(plan(optionsOf({ organizations: [PRO_ACME] }))).toEqual({
			kind: "fact",
			level: "pro",
		});
		// Kills a second plan offered beside one whose payment failed.
		expect(
			plan(
				optionsOf({
					organizations: [{ ...PRO_ACME, private: SetupPrivate.Inactive }],
				}),
			),
		).toEqual({ kind: "fact", level: "pro", billing: "acme" });
		// Kills a plan on a server that sells none.
		expect(plan(optionsOf({ plans: false }))).toBeUndefined();
		for (const trial of [true, false]) {
			expect(
				plan(
					optionsOf({
						organizations: [{ ...FREE_ACME, trial }],
						selected: nothing,
					}),
				),
			).toEqual({ kind: "cards", off: true, trial });
		}
		// An existing project keeps the plan of its organization.
		expect(
			plan(
				optionsOf({
					projects: [projectOf()],
					selected: { ...nothing, project: WIDGETS },
				}),
			),
		).toEqual({ kind: "fact", level: PlanLevel.Free });
	});

	// Kills a price that Billing no longer has.
	test("the bare metal rate is Billing's", () => {
		expect(PRO).toContain(`Bare metal ${BARE_METAL_RATE}`);
	});
});
