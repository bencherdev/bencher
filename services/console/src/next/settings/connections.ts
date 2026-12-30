import type {
	JsonCiAccess,
	JsonGitHubRepository,
	JsonLinkedRepository,
	JsonProjectCi,
	JsonProjectGitHub,
} from "../../types/bencher";
import { relativeTime } from "../reports/format";
import { isLive } from "../setup/link";
import type { Plain, ProjectSteps, SetupSteps } from "../setup/query";
import type { Ending } from "./Confirm";
import { formatDay } from "./keys";

export type Linked = Plain<JsonLinkedRepository>;
export type Access = Plain<JsonCiAccess>;
/** A repository that GitHub listed, with what a link to it did as the reader came back. */
type Listed = Pick<Plain<JsonGitHubRepository>, "full_name" | "link">;

/** The card's 3 reads. One that failed is absent, and says nothing of the others. */
export interface Reads {
	/** None on a server with no GitHub App, which links nothing. */
	github: Plain<JsonProjectGitHub> | "no_app" | undefined;
	ci: Plain<JsonProjectCi> | undefined;
	steps: ProjectSteps | undefined;
}

export type Press =
	/** GitHub's list of the repositories that the reader can link. */
	| "link"
	/** The app's page on GitHub, which installs, approves, or restores it. */
	| "install"
	| "unlink"
	| "grant"
	| "remove"
	| "change"
	/** Reads again what the row did not get. */
	| "retry";

interface Action {
	label: string;
	press: Press;
	/** What the button is called where its label is short. */
	name?: string;
	/** Whether it is the card's one primary action. */
	primary?: boolean;
}

/** A row of the card. It draws what it has, in this order. */
export interface Row {
	id:
		| "repository"
		| "status"
		| "linked_by"
		| "access"
		| "granted_by"
		| "last_used"
		| "ends"
		| "setup";
	label: string;
	/** A repository. */
	repository?: string;
	token?: { text: string; tone: "green" | "blue" | "yellow" | "red" };
	/** Why, or that there is nothing. */
	note?: string;
	text?: string;
	time?: { at: string; text: string };
	actions?: Action[];
	/** Whether the reader has something to do here, by the first action. */
	asks?: boolean;
}

/** Why the CI access gives nobody a token. Each word is that of the setup page, whose file would load with it. */
const ENDS = {
	unused: { text: "Unused for 7 days", tone: "yellow" },
	uninstalled: { text: "App uninstalled", tone: "yellow" },
	owner_changed: { text: "Owner changed", tone: "red" },
	renamed: { text: "Renamed", tone: "yellow" },
	suspended: { text: "Installation suspended", tone: "yellow" },
} as const satisfies Partial<
	Record<NonNullable<SetupSteps["ci"]["reason"]>, Row["token"]>
>;

const LINK: Action = { label: "Link repository", press: "link" };
const INSTALL: Action = { label: "Install on GitHub", press: "install" };
const NONE = "None";

/** The project's link to a repository, if it has one. */
export const linkOf = ({ github }: Reads): Linked | undefined =>
	typeof github === "object" ? github.linked_repository : undefined;

/** The project's CI access, while it works or waits for the app alone. */
export const liveOf = ({ ci }: Reads, now: number): Access | undefined =>
	isLive(ci?.access, now) ? ci?.access : undefined;

/** The setup's own repository by its name, when it is on the server's GitHub. */
const ownOf = ({ steps }: Reads): string | undefined => {
	const setup = steps?.setup;
	return setup?.server_github && setup.repository
		? new URL(setup.repository).pathname.replace(/^\/|\/$/g, "")
		: undefined;
};

/** Whether another repository than the setup's own one has the project. */
const isHeld = ({ steps }: Reads) =>
	steps?.setup?.ci.reason === "other_repository";

/** The setup's own repository, while another one keeps it from the project. Change repository names it. */
export const waitingOf = (reads: Reads): string | undefined =>
	isHeld(reads) ? ownOf(reads) : undefined;

/** The repository that the card speaks of, which Grant CI access names. */
export const nameOf = (reads: Reads, now: number): string | undefined => {
	const ci = reads.steps?.setup?.ci;
	return ci?.reason === "renamed"
		? ci.repository
		: (linkOf(reads)?.full_name ??
				liveOf(reads, now)?.repository ??
				// The setup's own one does not have the project, also when the read fails that names the one that does.
				(isHeld(reads) ? ci?.repository : ownOf(reads)));
};

/** Whether 2 names are of the same repository, which GitHub finds in any case. */
const isSame = (one: string, other: string) =>
	one.toLowerCase() === other.toLowerCase();

/** What Change repository ends: all that another repository has of the project. */
export const changeEnds = (
	reads: Reads,
	repository: string,
	now: number,
): Ending[] => {
	const access = liveOf(reads, now)?.repository;
	return [
		...unlinkedBy(reads, repository),
		...(access && !isSame(access, repository)
			? [{ label: "CI access", name: access, end: "removed" }]
			: []),
	];
};

/**
 * What a link to a repository of the list ends, which the reader confirms
 * first. It ends no CI access: beside that of another repository, the API
 * refuses the link (`holderOf`).
 */
export const linkEnds = (reads: Reads, repository: Listed): Ending[] => {
	if (isHolder(reads, repository)) {
		return [];
	}
	const { full_name, link } = repository;
	const own = ownOf(reads);
	const restarted =
		own && link !== "own" && !isSame(own, full_name) ? own : undefined;
	return link === "own" || (link === undefined && restarted === undefined)
		? []
		: [
				...unlinkedBy(reads, full_name),
				...(restarted
					? [{ label: "Setup", name: restarted, end: "restarted" }]
					: []),
			];
};

/**
 * Whether a link to a repository of the list also asks for its CI access, as a
 * setup needs both. A grant makes its repository the setup's own one, so a
 * link alone goes to a holder, which would end the wait of the setup's own one,
 * and to a project whose setup is on another host.
 */
export const linkGrants = (reads: Reads, repository: Listed): boolean => {
	const setup = reads.steps?.setup;
	return (
		setup !== undefined &&
		(setup.server_github || setup.repository === undefined) &&
		!isHolder(reads, repository)
	);
};

/**
 * Whether it is the repository that has the project while the setup's own one
 * waits. The API lists it with no `link`, also under a new name.
 */
const isHolder = (reads: Reads, { full_name, link }: Listed): boolean => {
	const linked = linkOf(reads)?.full_name;
	return (
		waitingOf(reads) !== undefined &&
		(link === undefined || (linked !== undefined && isSame(linked, full_name)))
	);
};

const unlinkedBy = (reads: Reads, repository: string): Ending[] => {
	const name = linkOf(reads)?.full_name;
	return name && !isSame(name, repository)
		? [{ label: "GitHub", name, end: "unlinked" }]
		: [];
};

/**
 * The other repository whose CI access makes the API refuse a link to this one,
 * with no name while the CI access is unread. A press on the card can have
 * changed the access since the API judged the list, so the access decides. The
 * API's word tells the one repository that has it under an older name.
 */
export const holderOf = (
	reads: Reads,
	repository: Listed,
	now: number,
): { name: string | undefined } | undefined => {
	const { full_name, link } = repository;
	if (reads.ci === undefined) {
		return link === "refused" ? { name: undefined } : undefined;
	}
	const name = liveOf(reads, now)?.repository;
	const isIts =
		waitingOf(reads) === undefined
			? link === "own"
			: isHolder(reads, repository);
	return name === undefined || isIts || isSame(name, full_name)
		? undefined
		: { name };
};

/** What the link, the CI access, and the setup say of GitHub, and what each lets the reader do. */
export const rowsOf = (
	reads: Reads,
	now: number,
	/** Whether the repositories that GitHub listed stand below, which take the place of Link repository. */
	isListed = false,
): Row[] => {
	const status = statusRow(reads);
	const repository = repositoryRow(reads, now, status !== undefined);
	const rows = [
		...(repository ? [repository] : []),
		...(status ? [status] : []),
		...linkedBy(reads),
		...accessRows(reads, now),
		...setupRows(reads),
	].map((row) => (isListed ? listed(row) : row));
	const asks = ASKS.find((id) => rows.some((row) => row.id === id && row.asks));
	return rows.map((row) => {
		const [first, ...rest] = row.actions ?? [];
		return first && row.id === asks
			? { ...row, actions: [{ ...first, primary: true }, ...rest] }
			: row;
	});
};
/** Where the card's one primary action is, by the first of these rows that asks for something. */
const ASKS: Row["id"][] = ["setup", "access", "status", "repository"];

const repositoryRow = (
	reads: Reads,
	now: number,
	hasStatus: boolean,
): Row | undefined => {
	const row: Row = { id: "repository", label: "Repository" };
	const name = nameOf(reads, now);
	const canLink = typeof reads.github === "object" && !hasStatus;
	return name === undefined && reads.github === undefined
		? // Nobody knows whether there is one.
			undefined
		: {
				...row,
				...(name === undefined ? { note: NONE } : { repository: name }),
				...(canLink ? { asks: true, actions: [LINK] } : {}),
			};
};

const statusRow = (reads: Reads): Row | undefined => {
	const { github, steps } = reads;
	const row = { id: "status", label: "Status" } as const;
	if (github === undefined) {
		return missed(row);
	}
	if (github === "no_app") {
		return undefined;
	}
	const link = github.linked_repository;
	if (link) {
		return { ...row, ...linkedStatus(link) };
	}
	const step = steps?.setup?.steps.find(
		({ step }) => step === "repository_linked",
	);
	switch (step?.reason) {
		case "not_linked":
			return {
				...row,
				token: { text: "Not linked", tone: "yellow" },
				asks: true,
				actions: [INSTALL, LINK],
			};
		case "administrator":
			return {
				...row,
				token: { text: "Waiting for an administrator", tone: "yellow" },
				actions: [{ label: "Approve on GitHub", press: "install" }, LINK],
			};
		case "installed":
			return {
				...row,
				token: { text: "Approved on GitHub", tone: "blue" },
				asks: true,
				actions: [LINK],
			};
		case "needs_push":
			return {
				...row,
				token: { text: "Needs push access", tone: "yellow" },
				actions: [LINK],
			};
	}
	return undefined;
};

const linkedStatus = ({
	status,
	reason,
}: Linked): Pick<Row, "token" | "note" | "asks" | "actions"> => {
	const unlink: Action = { label: "Unlink", press: "unlink" };
	return status === "connected"
		? { token: { text: "Connected", tone: "green" }, actions: [unlink] }
		: {
				token: { text: "Disconnected", tone: "red" },
				...(reason ? { note: DISCONNECTED[reason] } : {}),
				asks: true,
				actions: [
					reason === "suspended"
						? { label: "Restore on GitHub", press: "install" }
						: INSTALL,
					unlink,
				],
			};
};
const DISCONNECTED: Record<NonNullable<Linked["reason"]>, string> = {
	uninstalled: ENDS.uninstalled.text,
	suspended: ENDS.suspended.text,
	removed: "Removed from the installation",
};

/** Link repository is in the rows of the list, and Install on GitHub is there for a repository that is in none. */
const listed = (row: Row): Row => {
	if (row.id !== "repository" && row.id !== "status") {
		return row;
	}
	const { asks: _asks, actions, ...rest } = row;
	const isLink = actions?.some(({ press }) => press === "link");
	const isStatus = row.id === "status";
	const kept = (actions ?? []).filter(({ press }) => press !== "link");
	const hasInstall = kept.some(({ press }) => press === "install");
	return {
		...rest,
		actions:
			(isLink || (isStatus && row.token)) && !hasInstall
				? [INSTALL, ...kept]
				: kept,
	};
};

const linkedBy = (reads: Reads): Row[] => {
	const link = linkOf(reads);
	return link
		? [
				{
					id: "linked_by",
					label: "Linked by",
					text: link.user.name,
					time: dayOf(link.linked),
				},
			]
		: [];
};

const accessRows = (reads: Reads, now: number): Row[] => {
	const row = { id: "access", label: "CI access" } as const;
	if (reads.ci === undefined) {
		return [missed(row)];
	}
	const { access } = reads.ci;
	const live = liveOf(reads, now);
	const reason = endOf(reads, live !== undefined);
	const token = reason
		? ENDS[reason]
		: live &&
			(live.proven
				? ({ text: "Granted", tone: "green" } as const)
				: ({ text: "Not proven", tone: "yellow" } as const));
	const canGrant =
		(live === undefined || reason === "renamed") && mayGrant(reads, now);
	return [
		{
			...row,
			...(token ? { token } : { note: NONE }),
			// With a key, CI needs no access.
			asks: canGrant && reads.steps?.setup?.ci.access !== "key",
			actions: [
				...(canGrant
					? [{ label: "Grant CI access", press: "grant" } as const]
					: []),
				...(live
					? [
							{
								label: "Remove",
								name: "Remove CI access",
								press: "remove",
							} as const,
						]
					: []),
			],
		},
		// An access that ended is shown only with its reason.
		...(access && token ? detailsOf(access, live !== undefined, now) : []),
	];
};

const detailsOf = (access: Access, isLive: boolean, now: number): Row[] => [
	{
		id: "granted_by",
		label: "Granted by",
		text: access.user.name,
		time: dayOf(access.created),
	},
	{
		id: "last_used",
		label: "Last used",
		...(access.last_used
			? {
					time: {
						at: access.last_used,
						text: relativeTime(Date.parse(access.last_used), now),
					},
				}
			: { text: "Never" }),
	},
	...(isLive && access.expiration
		? [
				{
					id: "ends",
					label: "Ends",
					time: dayOf(access.expiration),
				} as const,
			]
		: []),
];

/**
 * Why the CI access that the card speaks of gives nobody a token. A live one
 * can be of another repository than the setup's, so it says by itself that it
 * is suspended. The setup knows whose access ended, so else its word wins. An
 * access that a person removed is none.
 */
const endOf = (
	{ ci, steps }: Reads,
	isLive: boolean,
): keyof typeof ENDS | undefined => {
	const access = ci?.access;
	const reason = steps?.setup?.ci.reason;
	if (isLive && access?.suspended && reason !== "renamed") {
		return "suspended";
	}
	if (steps?.setup) {
		return reason === "other_repository" || reason === "removed"
			? undefined
			: reason;
	}
	// With the steps unread, it can be the access of another repository than the setup's.
	if (isLive || access === undefined || steps === undefined) {
		return undefined;
	}
	return access.end_reason === "uninstalled" ||
		access.end_reason === "owner_changed"
		? access.end_reason
		: "unused";
};

/** Only a repository on the server's GitHub gets CI access: the setup's, or in a project with no setup the linked one. */
const mayGrant = (reads: Reads, now: number) => {
	const { github, steps } = reads;
	// While another repository has the project, only the link says whether the API takes one.
	const isUnknown = isHeld(reads) && github === undefined;
	return steps?.setup
		? steps.setup.server_github &&
				!isUnknown &&
				nameOf(reads, now) !== undefined
		: steps !== undefined && linkOf(reads) !== undefined;
};

const setupRows = (reads: Reads): Row[] => {
	const row = { id: "setup", label: "Setup" } as const;
	if (reads.steps === undefined) {
		return [missed(row)];
	}
	const repository = waitingOf(reads);
	// Its dialog names what the change ends, which a read that failed leaves open.
	const canChange = reads.github !== undefined && reads.ci !== undefined;
	return repository === undefined
		? []
		: [
				{
					...row,
					repository,
					token: { text: "No access", tone: "yellow" },
					...(canChange
						? {
								asks: true,
								actions: [{ label: "Change repository", press: "change" }],
							}
						: {}),
				},
			];
};

const missed = (row: Pick<Row, "id" | "label">): Row => ({
	...row,
	note: "Did not load",
	actions: [{ label: "Retry", press: "retry", name: `Retry ${row.label}` }],
});

const dayOf = (at: string) => ({ at, text: formatDay(Date.parse(at)) });
