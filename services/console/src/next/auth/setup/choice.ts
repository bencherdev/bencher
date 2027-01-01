import type {
	JsonConsoleUser,
	JsonSetupChoice,
	JsonSetupOptions,
	JsonSetupOrganization,
	JsonSetupProject,
	JsonSetupProposal,
	JsonSetupRepository,
	Visibility,
} from "../../../types/bencher";

// Values, not the enums: importing them would put the shared types in this page's bundle.
const PUBLIC = "public" as Visibility;
const PRIVATE = "private" as Visibility;

/** What the project's row holds: nothing yet, a new project, or one that exists. */
export type Target =
	/** `name` is a project that the row shows and that cannot be chosen. */
	| { kind: "none"; name?: string | undefined }
	| { kind: "new"; organization: string | undefined; name: string }
	| { kind: "project"; uuid: string };

export interface Selection {
	/** None for a checkout with no remote. */
	repository: string | undefined;
	project: Target;
	/** For a new project alone. */
	visibility: Visibility | undefined;
	/** Buy Pro for the organization of a new project. */
	pro: boolean;
	/** Whether Pro was pressed for itself, and not selected by Private. */
	asked: boolean;
}

/** Why the server refused a choice, on the row that it is about or, as `form`, on none. */
export interface Refusal {
	row: "project" | "plan" | "form";
	text: string;
}

/** The other projects of the person, which the checkout does not name. */
export type Others = Pick<JsonConsoleUser, "organizations"> & {
	projects: Pick<
		JsonConsoleUser["projects"][number],
		"uuid" | "name" | "organization"
	>[];
};

/** A choice that was approved, with its project's name as the row shows it. */
export interface Approved {
	choice: JsonSetupChoice;
	selection: Selection;
	name: string | undefined;
}

/** What the page reads of a project that the checkout does not lead to. */
export interface Facts {
	visibility: Visibility;
	/** The repository that holds the project, which an approval never changes. */
	holder: string | undefined;
	/** The one that the project names: its holder, or else that of its setup, which an approval changes. */
	repository: string | undefined;
}

export const visibilityName = (visibility: Visibility) =>
	visibility === PUBLIC ? "Public" : "Private";

const HOURLY = "Bare metal $1.00 an hour";
const TRIAL = "1-month free trial";
export const FREE = [
	"$0 a month",
	"Public projects",
	"1 bare metal job, 5 min",
];
export const PRO = [
	"$100 a month",
	TRIAL,
	"Private projects",
	"250 series",
	HOURLY,
];
/** Pro for an organization that has it, which its public projects have too. */
const PAID = [
	"$100 a month",
	"Public and private projects",
	"250 series",
	HOURLY,
];
/** Pro without the trial, which only an organization's first subscription has. */
export const proFacts = (trial: boolean) =>
	trial ? PRO : PRO.filter((fact) => fact !== TRIAL);
/** What a plan that an organization has gives. */
export const planFacts = (level: string) =>
	level === "free"
		? FREE
		: level === "pro"
			? PAID
			: ["Public and private projects"];

export const selectionOf = (options: JsonSetupOptions): Selection => {
	const { repository, project, organization, name, visibility, pro } =
		options.selected;
	const target: Target = project
		? { kind: "project", uuid: project }
		: name === undefined
			? { kind: "none", name: options.no_access[0] }
			: { kind: "new", organization, name };
	return whole(
		options,
		listed(options, {
			repository,
			project: target,
			visibility,
			pro: pro === true,
			asked: pro === true && visibility === PUBLIC,
		}),
	);
};

/** The selection with no repository that the page does not list, which nobody could see. */
const listed = (
	options: JsonSetupOptions,
	selection: Selection,
): Selection => ({
	...selection,
	repository: repositoryAt(options, selection.repository)?.repository,
});

/** What the row says against a choice that nobody has made yet. */
export const refusalOf = (options: JsonSetupOptions): Refusal | undefined => {
	const { project } = selectionOf(options);
	return project.kind === "none" && project.name !== undefined
		? { row: "project", text: NO_ACCESS }
		: undefined;
};
export const NO_ACCESS = "No access";
export const DELETED = "Deleted";
const EXISTS = "Exists as";

/**
 * What the row says of a project that another approval of the same setup made
 * with the other visibility, if this is why the API refused: its message then
 * names the project by its slug, and no other refusal names one.
 */
export const madeBefore = (
	options: JsonSetupOptions,
	message: string | undefined,
) => {
	const made = options.projects.find(({ slug }) =>
		message?.includes(`(${slug})`),
	);
	return (
		made &&
		`${EXISTS} ${visibilityName(made.visibility)} in ${organizationName(options, undefined, made.organization)}`
	);
};

/** The organization that a new project would go to. */
const organizationFor = (
	options: JsonSetupOptions,
	{ project }: Pick<Selection, "project">,
): JsonSetupOrganization | undefined =>
	project.kind === "new"
		? options.organizations.find(({ uuid }) => uuid === project.organization)
		: undefined;

/**
 * The selection with the plan that it needs, and no other: Private buys Pro where the
 * organization has no plan, and an organization that has one buys nothing. A
 * private project that is not possible has no visibility yet.
 */
const whole = (options: JsonSetupOptions, selection: Selection): Selection => {
	const privacy: string | undefined = organizationFor(
		options,
		selection,
	)?.private;
	const isUpgrade = privacy === "upgrade";
	if (selection.visibility !== PRIVATE) {
		return { ...selection, pro: isUpgrade && selection.pro };
	}
	return isUpgrade || privacy === "available"
		? { ...selection, pro: isUpgrade }
		: { ...selection, visibility: undefined, pro: false };
};

/** A new project's visibility: public only for a repository that the server reads as public. */
const usual = (options: JsonSetupOptions, selection: Selection): Selection =>
	whole(options, {
		...selection,
		visibility: isPublic(options, selection.repository) ? PUBLIC : PRIVATE,
		pro: false,
		asked: false,
	});

const repositoryAt = (
	options: JsonSetupOptions,
	repository: string | undefined,
) => options.repositories.find((listed) => listed.repository === repository);

const isPublic = (
	options: JsonSetupOptions,
	repository: string | undefined,
) => {
	const visibility: string | undefined = repositoryAt(
		options,
		repository,
	)?.visibility;
	return visibility === "public";
};

/**
 * Another repository, whose new project starts over: in the organization and
 * with the visibility that the server would select for it.
 */
export const pickRepository = (
	options: JsonSetupOptions,
	selection: Selection,
	repository: string,
): Selection => {
	const next = { ...selection, repository };
	if (next.project.kind !== "new") {
		return next;
	}
	const home = homeOf(options, !isPublic(options, repository));
	return usual(options, {
		...next,
		project: { ...next.project, organization: home?.uuid },
	});
};

/** The organization for a new project: the first with a plan, or else that can buy one, if it needs one. */
const homeOf = (options: JsonSetupOptions, needsPlan: boolean) => {
	const homes = options.organizations.filter(({ create }) => create);
	const first = (privacy: string) =>
		homes.find((home) => (home.private as string) === privacy);
	return (
		(needsPlan ? (first("available") ?? first("upgrade")) : undefined) ??
		homes[0]
	);
};

/** Another project. A new one keeps the visibility that the last new one had. */
export const pickProject = (
	options: JsonSetupOptions,
	selection: Selection,
	project: Target,
): Selection => {
	const next = { ...selection, project };
	return project.kind !== "new"
		? { ...next, visibility: undefined, pro: false, asked: false }
		: selection.visibility === undefined
			? usual(options, next)
			: whole(options, next);
};

export const pickVisibility = (
	options: JsonSetupOptions,
	selection: Selection,
	visibility: Visibility,
): Selection =>
	whole(options, { ...selection, visibility, pro: selection.asked });

/** Free has no private project, so it selects Public. */
export const pickPlan = (
	options: JsonSetupOptions,
	selection: Selection,
	pro: boolean,
): Selection =>
	whole(options, {
		...selection,
		visibility: pro ? selection.visibility : PUBLIC,
		pro,
		asked: pro,
	});

/** What Approve sends, once the choice is whole. */
export const choiceOf = (
	options: JsonSetupOptions,
	selection: Selection,
): JsonSetupChoice | undefined => {
	const { repository, project, visibility, pro } = selection;
	const on = repository === undefined ? {} : { repository };
	if (options.repositories.length > 0 && repository === undefined) {
		return undefined;
	}
	switch (project.kind) {
		case "none":
			return undefined;
		case "project":
			return { ...on, project: project.uuid };
		case "new":
			return visibility === undefined
				? undefined
				: {
						...on,
						...(project.organization === undefined
							? {}
							: { organization: project.organization }),
						name: project.name,
						visibility,
						pro,
					};
	}
};

/** The project of the options that is chosen, if the checkout leads to it. */
export const projectOf = (
	options: JsonSetupOptions,
	{ project }: Selection,
): JsonSetupProject | undefined =>
	project.kind === "project"
		? options.projects.find(({ uuid }) => uuid === project.uuid)
		: undefined;

/**
 * Whether an approval lets the repository's jobs send runs without a key. Nobody
 * knows of a project that exists before its facts are read.
 */
export const isGivenCi = (
	options: JsonSetupOptions,
	selection: Selection,
	facts: Facts | undefined,
) => {
	const repository = repositoryAt(options, selection.repository);
	return (
		repository !== undefined &&
		(repository.ci || isLinked(options, selection, repository)) &&
		(selection.project.kind !== "project" ||
			isFree(options, selection, repository, facts))
	);
};

/**
 * Whether the chosen project's own link is to the repository, which gives it CI
 * access also when the server cannot read it for the reader. The options judge the
 * first repository alone.
 */
const isLinked = (
	options: JsonSetupOptions,
	selection: Selection,
	repository: JsonSetupRepository,
) =>
	repository === options.repositories[0] &&
	(projectOf(options, selection)?.ci.job as string | undefined) === "detach";

/** Whether no other repository holds the chosen project. */
const isFree = (
	options: JsonSetupOptions,
	selection: Selection,
	repository: JsonSetupRepository,
	facts: Facts | undefined,
) => {
	const project = projectOf(options, selection);
	if (!project) {
		return (
			facts !== undefined &&
			(facts.holder === undefined || isSame(facts.holder, selection.repository))
		);
	}
	const { reason, repository: holder } = project.ci;
	// The options judge the first repository alone.
	return repository === options.repositories[0]
		? (reason as string | undefined) !== "other_repository"
		: holder === undefined || isSame(holder, repositoryName(repository));
};

/** A repository as its row names it: on the server's GitHub by its name alone. */
export const repositoryName = ({
	repository,
	github,
}: Pick<JsonSetupRepository, "repository" | "github">) => {
	const { host, pathname } = new URL(repository);
	const written = pathname.slice(1);
	const decoded = decodeURIComponent(written);
	const path = HIDDEN.test(decoded) ? written : decoded;
	return github ? path : `${host}/${path}`;
};

/**
 * What nobody sees, or what turns the text around it: the characters that the
 * API refuses in the other texts of a setup.
 */
const HIDDEN = /[\p{C}\p{Default_Ignorable_Code_Point}\u2800]|(?! )\p{Z}/u;

/** Who can see the repository, and its remotes when the checkout has several repositories. */
export const repositoryLine = (
	repositories: JsonSetupRepository[],
	{ repository, visibility, github, remotes }: JsonSetupRepository,
	proposal: JsonSetupProposal | undefined,
) => {
	const claimed = proposal?.repositories.find(
		(remote) => remote.repository === repository,
	)?.github?.private;
	const seen: string =
		(visibility as string) === "unknown" && claimed ? "private" : visibility;
	const line =
		github && seen !== "unknown" ? `${seen} on GitHub` : "visibility unknown";
	return repositories.length > 1 && remotes.length > 0
		? `${line} · ${remotes.join(", ")}`
		: line;
};

const isSame = (one: string | undefined, other: string | undefined) =>
	one?.toLowerCase() === other?.toLowerCase();

/** A repository that a project names, which can be on any host. */
const nameOf = (options: JsonSetupOptions, repository: string) => {
	const host = options.repositories.find(({ github }) => github)?.repository;
	return repositoryName({
		repository,
		github:
			host !== undefined && new URL(host).host === new URL(repository).host,
	});
};

/** An organization by its name, and by its slug too when another one shares the name. */
const organizationName = (
	options: JsonSetupOptions,
	others: Others | undefined,
	organization: string | undefined,
) => {
	const homes = [...options.organizations, ...(others?.organizations ?? [])];
	const home = homes.find(({ uuid }) => uuid === organization);
	if (!home) {
		return "";
	}
	const { uuid, name, slug } = home;
	const isShared = homes.some(
		(other) => other.name === name && other.uuid !== uuid,
	);
	return isShared && slug !== undefined ? `${name} (${slug})` : name;
};

export interface ProjectGroup {
	label: string;
	projects: { name: string; target: Target; disabled?: boolean }[];
}

/**
 * Every project that the setup can be for, by its group: those the checkout
 * names and the person cannot manage, those it leads to, a new one in each
 * organization, and then the person's other projects.
 */
export const projectGroups = (
	options: JsonSetupOptions,
	selection: Selection,
	others: Others | undefined,
): ProjectGroup[] => {
	const { project: chosen } = selection;
	const groups: ProjectGroup[] = [];
	const add = (label: string, project: ProjectGroup["projects"][number]) => {
		const group = groups.find((group) => group.label === label);
		if (group) {
			group.projects.push(project);
		} else {
			groups.push({ label, projects: [project] });
		}
	};
	const refused = new Set<string>(options.no_access);
	if (chosen.kind === "none" && chosen.name !== undefined) {
		refused.add(chosen.name);
	}
	for (const name of refused) {
		add(NO_ACCESS, { name, target: { kind: "none", name }, disabled: true });
	}
	for (const project of options.projects) {
		const organization = organizationName(
			options,
			others,
			project.organization,
		);
		const isOwn = options.repositories.some(({ repository }) =>
			isSame(repository, project.repository),
		);
		const named = project.repository
			? nameOf(options, project.repository)
			: "no repository";
		add(isOwn ? `In ${organization}` : `${organization} · ${named}`, {
			name: project.name,
			target: { kind: "project", uuid: project.uuid },
		});
	}
	for (const { uuid, create } of options.organizations) {
		if (create) {
			const fresh = chosen.kind === "new" ? chosen.name : options.new_name;
			add(`New in ${organizationName(options, others, uuid)}`, {
				name: fresh,
				target: { kind: "new", organization: uuid, name: fresh },
			});
		}
	}
	const listed = new Set(options.projects.map(({ uuid }) => uuid));
	for (const { uuid, name, organization } of others?.projects ?? []) {
		if (!listed.has(uuid)) {
			add(
				`Your projects in ${organizationName(options, others, organization)}`,
				{
					name,
					target: { kind: "project", uuid },
				},
			);
		}
	}
	return groups;
};

/** Where the chosen project is, or what there is to choose. */
export const projectLine = (
	options: JsonSetupOptions,
	selection: Selection,
	others: Others | undefined,
	facts: Facts | undefined,
): string => {
	const { project } = selection;
	const organization = (uuid: string | undefined) =>
		organizationName(options, others, uuid);
	switch (project.kind) {
		case "new":
			return `New in ${organization(project.organization)}`;
		case "project": {
			const found =
				projectOf(options, selection) ??
				others?.projects.find(({ uuid }) => uuid === project.uuid);
			if (!found) {
				return "";
			}
			const named =
				projectOf(options, selection)?.repository ?? facts?.repository;
			const line = `In ${organization(found.organization)}`;
			return named === undefined || isSame(named, selection.repository)
				? line
				: `${line} · ${nameOf(options, named)}`;
		}
		case "none": {
			const [first, ...rest] = options.projects;
			if (!first) {
				return "";
			}
			const home = organization(first.organization);
			if (rest.length === 0) {
				return `${first.name} in ${home}, or a new one`;
			}
			const count = `${options.projects.length} projects`;
			return rest.every(
				(project) => project.organization === first.organization,
			)
				? `${count} in ${home}`
				: count;
		}
	}
};

export type Plan =
	| { kind: "cards"; off: boolean; trial: boolean }
	/** The plan that the organization has, and whose Billing repairs it if it is not active. */
	| { kind: "fact"; level: string; billing?: string };

/** What the plan's row holds, unless the server sells none or nobody knows. */
export const planOf = (
	options: JsonSetupOptions,
	selection: Selection,
): Plan | undefined => {
	const { project } = selection;
	if (!options.plans) {
		return undefined;
	}
	if (project.kind === "none") {
		const trial = homeOf(options, false)?.trial ?? true;
		return { kind: "cards", off: true, trial };
	}
	const uuid =
		project.kind === "new"
			? project.organization
			: projectOf(options, selection)?.organization;
	const organization = options.organizations.find((home) => home.uuid === uuid);
	const level: string | undefined = organization?.plan;
	if (!organization || level === undefined) {
		return undefined;
	}
	const privacy: string = organization.private;
	if (project.kind === "new" && privacy === "upgrade") {
		return { kind: "cards", off: false, trial: organization.trial };
	}
	return {
		kind: "fact",
		level,
		...(privacy === "inactive" && organization.slug !== undefined
			? { billing: organization.slug }
			: {}),
	};
};

/** Whether the organization of a new project can have a private one, now or with Pro. */
export const canBePrivate = (
	options: JsonSetupOptions,
	selection: Selection,
) => {
	const privacy: string | undefined = organizationFor(
		options,
		selection,
	)?.private;
	return privacy === "available" || privacy === "upgrade";
};

/** What the person chose, over options that were read again, with the plan that it needs now. */
export const keptSelection = (
	options: JsonSetupOptions,
	selection: Selection,
): Selection => whole(options, listed(options, selection));

/** Whether Approve would send what the server has selected. */
export const isSelected = (options: JsonSetupOptions, selection: Selection) =>
	JSON.stringify(choiceOf(options, selection)) ===
	JSON.stringify(choiceOf(options, selectionOf(options)));

/**
 * The selection once the server refused it. A project that is gone, or that the
 * person cannot manage, stays on its row as what cannot be chosen, and anything
 * else stays as it was, with the plan that it needs now.
 */
export const refusedSelection = (
	options: JsonSetupOptions,
	approved: Approved | undefined,
	{ row, text }: Refusal,
): Selection => {
	const selection = keptSelection(
		options,
		approved?.selection ?? selectionOf(options),
	);
	return row === "project" && !text.startsWith(EXISTS)
		? {
				...selection,
				project: { kind: "none", name: approved?.name },
				visibility: undefined,
				pro: false,
				asked: false,
			}
		: selection;
};
