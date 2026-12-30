import { describe, expect, test } from "vitest";
import { GITLAB, NOW, before, setupOf } from "../setup/fixtures";
import { rowsOf as setupRowsOf } from "../setup/steps";
import {
	type Case,
	type Ci,
	GRANTED,
	NOT_PROVEN,
	OWNER_CHANGED,
	STATES,
	UNINSTALLED,
	UNUSED,
	HELD,
	accessOf,
	linkTo,
	stepsOf,
} from "./cardStates";
import {
	type Row,
	changeEnds,
	holderOf,
	linkEnds,
	linkGrants,
	nameOf,
	rowsOf,
} from "./connections";

const AT = Date.parse(NOW);

const readsOf = ({ github = {}, ci = {}, steps = {} }: Partial<Case>) => ({
	github: github === "failed" ? undefined : github,
	ci: ci === "failed" ? undefined : ci,
	steps: steps === "failed" ? undefined : steps,
});
const rows = (facts: Partial<Case>) =>
	rowsOf(readsOf(facts), AT, facts.listed !== undefined);
const row = (id: Row["id"], facts: Partial<Case>) =>
	rows(facts).find((row) => row.id === id);
/** A row in a few words: what it says, and its buttons, the primary one with a star. */
const said = ({ label, actions = [], ...row }: Row) => [
	label,
	[row.repository, row.token?.text, row.note, row.text, row.time?.text]
		.filter((part) => part !== undefined)
		.join(" "),
	...actions.map(({ label, primary }) => (primary ? `${label} *` : label)),
];
const saidOf = (name: string) => {
	const state = STATES[name];
	if (!state) {
		throw new Error(`No state ${name}`);
	}
	return rows(state).map(said);
};
const buttons = (id: Row["id"], facts: Partial<Case>) =>
	row(id, facts)?.actions?.map(({ label }) => label) ?? [];

const LINKED_BY = ["Linked by", "Ada Park Dec 25, 2026"];
const GRANTED_BY = ["Granted by", "Ada Park Dec 25, 2026"];
const NEVER = ["Last used", "Never"];
const ENDS = ["Ends", "Jan 1, 2027"];
const WIDGETS = ["Repository", "acme/widgets"];
const CONNECTED = ["Status", "Connected", "Unlink"];

// Kills a row that is missing, misplaced, or says another thing than the board,
// and a button in a row that it does not change.
describe("the rows of each state", () => {
	test.each([
		[
			"granted",
			[
				WIDGETS,
				CONNECTED,
				LINKED_BY,
				["CI access", "Granted", "Remove"],
				GRANTED_BY,
				["Last used", "2h ago"],
			],
		],
		[
			"the app not installed",
			[
				WIDGETS,
				["Status", "Not linked", "Install on GitHub *", "Link repository"],
				["CI access", "Not proven", "Remove"],
				GRANTED_BY,
				NEVER,
				ENDS,
			],
		],
		[
			"waiting for an administrator",
			[
				WIDGETS,
				[
					"Status",
					"Waiting for an administrator",
					"Approve on GitHub",
					"Link repository",
				],
				["CI access", "Not proven", "Remove"],
				GRANTED_BY,
				NEVER,
				ENDS,
			],
		],
		[
			"the administrator approved",
			[
				WIDGETS,
				["Status", "Approved on GitHub", "Link repository *"],
				["CI access", "Not proven", "Remove"],
				GRANTED_BY,
				NEVER,
				ENDS,
			],
		],
		[
			"needs push access",
			[
				WIDGETS,
				["Status", "Needs push access", "Link repository"],
				["CI access", "Not proven", "Remove"],
				GRANTED_BY,
				NEVER,
				ENDS,
			],
		],
		[
			"linked before the release, or removed",
			[
				WIDGETS,
				CONNECTED,
				LINKED_BY,
				["CI access", "None", "Grant CI access *"],
			],
		],
		[
			"the owner changed on GitHub",
			[
				WIDGETS,
				CONNECTED,
				LINKED_BY,
				["CI access", "Owner changed", "Grant CI access *"],
				GRANTED_BY,
				["Last used", "3d ago"],
			],
		],
		[
			"not used for 7 days",
			[
				WIDGETS,
				CONNECTED,
				LINKED_BY,
				["CI access", "Unused for 7 days", "Grant CI access *"],
				["Granted by", "Ada Park Dec 18, 2026"],
				NEVER,
			],
		],
		[
			"the app was uninstalled",
			[
				WIDGETS,
				[
					"Status",
					"Disconnected App uninstalled",
					"Install on GitHub",
					"Unlink",
				],
				["Linked by", "Ada Park Dec 18, 2026"],
				["CI access", "App uninstalled", "Grant CI access *"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
			],
		],
		[
			"the app is suspended",
			[
				WIDGETS,
				[
					"Status",
					"Disconnected Installation suspended",
					"Restore on GitHub *",
					"Unlink",
				],
				["Linked by", "Ada Park Dec 18, 2026"],
				["CI access", "Installation suspended", "Remove"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
			],
		],
		[
			"the repository was renamed",
			[
				["Repository", "acme-robotics/warehouse-routing-simulation"],
				["Status", "Not linked", "Install on GitHub", "Link repository"],
				["CI access", "Renamed", "Grant CI access *", "Remove"],
				GRANTED_BY,
				NEVER,
				ENDS,
			],
		],
		[
			"held by acme/old",
			[
				["Repository", "acme/old"],
				CONNECTED,
				["Linked by", "Ada Park Dec 18, 2026"],
				["CI access", "Granted", "Remove"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
				["Setup", "acme/widgets No access", "Change repository *"],
			],
		],
		[
			"held by acme/old, suspended",
			[
				["Repository", "acme/old"],
				[
					"Status",
					"Disconnected Installation suspended",
					"Restore on GitHub",
					"Unlink",
				],
				["Linked by", "Ada Park Dec 18, 2026"],
				["CI access", "Installation suspended", "Remove"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
				["Setup", "acme/widgets No access", "Change repository *"],
			],
		],
		[
			"held by the CI access of acme/old alone",
			[
				["Repository", "acme/old", "Link repository"],
				["CI access", "Granted", "Remove"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
				["Setup", "acme/widgets No access", "Change repository *"],
			],
		],
		[
			"held by the link of acme/old alone",
			[
				["Repository", "acme/old"],
				CONNECTED,
				["Linked by", "Ada Park Dec 18, 2026"],
				["CI access", "None", "Grant CI access"],
				["Setup", "acme/widgets No access", "Change repository *"],
			],
		],
		[
			"no GitHub App, held by acme/old",
			[
				["Repository", "acme/old"],
				["CI access", "Granted", "Remove"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
				["Setup", "acme/widgets No access", "Change repository *"],
			],
		],
		[
			// Its dialog could not name what the change ends.
			"held by acme/old, and the CI access did not load",
			[
				["Repository", "acme/old"],
				CONNECTED,
				["Linked by", "Ada Park Dec 18, 2026"],
				["CI access", "Did not load", "Retry"],
				["Setup", "acme/widgets No access"],
			],
		],
		[
			"held by acme/old, and GitHub did not load",
			[
				["Repository", "acme/old"],
				["Status", "Did not load", "Retry"],
				["CI access", "Granted", "Remove"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
				["Setup", "acme/widgets No access"],
			],
		],
		[
			"held by the CI access of acme/old alone, which did not load",
			[
				["Repository", "acme/old", "Link repository *"],
				["CI access", "Did not load", "Retry"],
				["Setup", "acme/widgets No access"],
			],
		],
		[
			// The API gives the CI access to no other repository than the linked one.
			"held by the link of acme/old alone, which did not load",
			[
				["Repository", "acme/old"],
				["Status", "Did not load", "Retry"],
				["CI access", "None"],
				["Setup", "acme/widgets No access"],
			],
		],
		[
			"no setup",
			[
				["Repository", "None", "Link repository *"],
				["CI access", "None"],
			],
		],
		[
			"no setup, and a link",
			[
				WIDGETS,
				CONNECTED,
				LINKED_BY,
				["CI access", "None", "Grant CI access *"],
			],
		],
		[
			"CI has a key",
			[
				WIDGETS,
				["Status", "Not linked", "Install on GitHub *", "Link repository"],
				["CI access", "None", "Grant CI access"],
			],
		],
		[
			"a setup on GitLab",
			[
				["Repository", "None", "Link repository *"],
				["CI access", "None"],
			],
		],
		[
			"a setup on GitLab, and a link",
			[WIDGETS, CONNECTED, LINKED_BY, ["CI access", "None"]],
		],
		[
			"a setup on GitLab, and the app is suspended",
			[
				WIDGETS,
				[
					"Status",
					"Disconnected Installation suspended",
					"Restore on GitHub *",
					"Unlink",
				],
				["Linked by", "Ada Park Dec 18, 2026"],
				["CI access", "Installation suspended", "Remove"],
				["Granted by", "Ada Park Dec 18, 2026"],
				["Last used", "3d ago"],
			],
		],
		[
			"no GitHub App",
			[WIDGETS, ["CI access", "Not proven", "Remove"], GRANTED_BY, NEVER, ENDS],
		],
		[
			"no GitHub App, removed",
			[WIDGETS, ["CI access", "None", "Grant CI access *"]],
		],
		[
			"no GitHub App, not used for 7 days",
			[
				WIDGETS,
				["CI access", "Unused for 7 days", "Grant CI access *"],
				["Granted by", "Ada Park Dec 18, 2026"],
				NEVER,
			],
		],
		[
			"no GitHub App, the owner changed",
			[
				["Repository", "globex/widgets"],
				["CI access", "Owner changed", "Grant CI access *"],
				GRANTED_BY,
				["Last used", "3d ago"],
			],
		],
		[
			"no GitHub App, a setup on GitLab",
			[
				["Repository", "None"],
				["CI access", "None"],
			],
		],
		[
			"no GitHub App, no setup",
			[
				["Repository", "None"],
				["CI access", "None"],
			],
		],
		[
			"GitHub did not load",
			[
				WIDGETS,
				["Status", "Did not load", "Retry"],
				["CI access", "Granted", "Remove"],
				GRANTED_BY,
				["Last used", "2h ago"],
			],
		],
		[
			// Nobody else holds the project, so the CI access needs no word of the link.
			"removed, and GitHub did not load",
			[
				WIDGETS,
				["Status", "Did not load", "Retry"],
				["CI access", "None", "Grant CI access *"],
			],
		],
		[
			"the CI access did not load",
			[WIDGETS, CONNECTED, LINKED_BY, ["CI access", "Did not load", "Retry"]],
		],
		[
			"the setup did not load",
			[
				WIDGETS,
				CONNECTED,
				LINKED_BY,
				["CI access", "Granted", "Remove"],
				GRANTED_BY,
				["Last used", "2h ago"],
				["Setup", "Did not load", "Retry"],
			],
		],
		[
			// Nobody knows whether there is a repository.
			"nothing loaded",
			[
				["Status", "Did not load", "Retry"],
				["CI access", "Did not load", "Retry"],
				["Setup", "Did not load", "Retry"],
			],
		],
	])("%s", (name, expected) => {
		expect(saidOf(name)).toEqual(expected);
	});

	// Kills a state that the card has no primary action for, or another one.
	test.each(Object.entries(STATES))("%s has its primary action", (_, state) => {
		const primary = rows(state).flatMap(({ actions = [] }) =>
			actions.filter(({ primary }) => primary).map(({ label }) => label),
		);
		expect(primary).toEqual(state.primary === undefined ? [] : [state.primary]);
	});
});

// Kills the old name of a renamed repository, which its CI access still has.
test("the link names the repository before its CI access does", () => {
	const reads = readsOf({ github: linkTo("acme/gadgets"), ci: GRANTED });
	expect(nameOf(reads, AT)).toBe("acme/gadgets");
});

describe("Link repository", () => {
	const LINKS = [
		undefined,
		"todo",
		"not linked",
		"administrator",
		"installed",
		"needs push",
		// The steps and the link are 2 reads, so 1 can be older.
		"linked",
		"suspended",
		"uninstalled",
	] as const;

	// Kills a project with the app and no link that has no way to link, or 2.
	test.each(LINKS)("is there once with no link, and the step %s", (link) => {
		const all = rows({ steps: stepsOf({ link }) }).flatMap(
			({ actions = [] }) => actions,
		);
		expect(all.filter(({ press }) => press === "link")).toHaveLength(1);
	});

	// Kills an offer that the API refuses.
	test.each(LINKS)("is not there with no app, and the step %s", (link) => {
		const all = rows({
			github: "no_app",
			steps: stepsOf({ link }),
		}).flatMap(({ actions = [] }) => actions);
		expect(
			all.filter(({ press }) => press === "link" || press === "install"),
		).toEqual([]);
	});

	// Kills a second way to link beside the list, and a list with no way to a
	// repository that is not in it.
	test("gives way to the list, which has Install on GitHub beside it", () => {
		const listed = { listed: [] };
		expect(buttons("repository", listed)).toEqual(["Install on GitHub"]);
		const status = (facts: Partial<Case>) =>
			buttons("status", { ...listed, ...facts });
		expect(status({ steps: stepsOf({ link: "installed" }) })).toEqual([
			"Install on GitHub",
		]);
		expect(status({ steps: stepsOf({ link: "not linked" }) })).toEqual([
			"Install on GitHub",
		]);
		expect(status({ steps: stepsOf({ link: "administrator" }) })).toEqual([
			"Approve on GitHub",
		]);
		expect(status({ github: linkTo() })).toEqual([
			"Install on GitHub",
			"Unlink",
		]);
		expect(status({ github: "failed" })).toEqual(["Retry"]);
	});
});

describe("the CI access", () => {
	// Kills the word of an access that ended for the holder, given to the
	// repository that waits.
	test("of acme/old ran out while acme/widgets waits: None, and Grant names acme/widgets", () => {
		const facts = {
			ci: accessOf(UNUSED, "acme/old"),
			steps: {
				setup: {
					...setupOf({
						link: "not linked",
						wanted: "https://github.com/acme/widgets",
					}),
					ci: { access: "key", proven: false, job: "wait" },
				},
			},
		} satisfies Partial<Case>;
		expect(rows(facts).map(said)).toEqual([
			WIDGETS,
			["Status", "Not linked", "Install on GitHub *", "Link repository"],
			["CI access", "None", "Grant CI access"],
		]);
		expect(nameOf(readsOf(facts), AT)).toBe("acme/widgets");
	});

	// Kills an access that ended drawn for the holder that has only a link.
	test("of the holder ended: None, and no details", () => {
		const { github, steps } = STATES["held by acme/old"] ?? {};
		const facts = {
			...(github ? { github } : {}),
			...(steps ? { steps } : {}),
			ci: accessOf(UNUSED, "acme/old"),
		};
		expect(rows(facts).map(said).slice(3)).toEqual([
			["CI access", "None", "Grant CI access"],
			["Setup", "acme/widgets No access", "Change repository *"],
		]);
	});

	// Kills a project with no setup whose access says nothing of its end, and an
	// offer that the API refuses: with no link, no repository is named.
	test.each([
		["Granted", GRANTED, ["Remove"]],
		["Not proven", NOT_PROVEN, ["Remove"]],
		[
			"Installation suspended",
			accessOf({ proven: before(0), suspended: true }),
			["Remove"],
		],
		["Unused for 7 days", accessOf(UNUSED), ["Grant CI access"]],
		["App uninstalled", UNINSTALLED, ["Grant CI access"]],
		["Owner changed", OWNER_CHANGED, ["Grant CI access"]],
	])("with no setup reads %s", (word, ci, actions) => {
		const linked = { github: linkTo(), ci };
		expect(row("access", linked)?.token?.text).toBe(word);
		expect(buttons("access", linked)).toEqual(actions);
		expect(row("granted_by", linked)).toBeDefined();
		expect(buttons("access", { ci })).toEqual(
			actions.filter((action) => action === "Remove"),
		);
	});

	// Kills a guess at whose access ended, and an offer, while the setup is unread.
	test("with the setup unread names no end, and offers nothing but Remove", () => {
		const unread = { github: linkTo(), steps: "failed" } as const;
		expect(
			said(row("access", { ...unread, ci: accessOf(UNUSED) }) as Row),
		).toEqual(["CI access", "None"]);
		expect(
			row("granted_by", { ...unread, ci: accessOf(UNUSED) }),
		).toBeUndefined();
		expect(buttons("access", { ...unread, ci: NOT_PROVEN })).toEqual([
			"Remove",
		]);
	});

	// Kills a new name that waits after the old access ended with a Remove.
	test("of a renamed repository has Remove only while it is live", () => {
		const steps = stepsOf({
			access: "renamed",
			ci: { repository: "acme/gadgets" },
		});
		const name = (ci: Ci) => row("repository", { ci, steps });
		expect(name(accessOf(UNUSED))?.repository).toBe("acme/gadgets");
		expect(buttons("access", { ci: accessOf(UNUSED), steps })).toEqual([
			"Grant CI access",
		]);
		expect(buttons("access", { ci: NOT_PROVEN, steps })).toEqual([
			"Grant CI access",
			"Remove",
		]);
	});

	// Kills a suspended access that reads as one that works, which no job gets a
	// token through, and one that hides the new name that the reader has to approve.
	test.each([
		[undefined, "Installation suspended"],
		["other_repository", "Installation suspended"],
		["suspended", "Installation suspended"],
		["renamed", "Renamed"],
	] as const)(
		"that is suspended, and the setup's reason %s",
		(access, word) => {
			const suspended = { ci: accessOf({ suspended: true }) };
			const facts = { ...suspended, steps: stepsOf({ access }) };
			expect(row("access", facts)?.token?.text).toBe(word);
		},
	);

	// Kills an access that a person removed, shown as one to restore on GitHub.
	test("that is suspended and ended reads None", () => {
		const ci = accessOf({ suspended: true, ended: NOW });
		const facts = { ci, steps: stepsOf({ access: "removed" }) };
		expect(row("access", facts)?.note).toBe("None");
	});

	// Kills an offer that would make a GitLab setup the one of a GitHub repository.
	test("of a setup on another host is never offered", () => {
		for (const github of [{}, linkTo(), "no_app"] as const) {
			const facts = { github, steps: stepsOf({ ...GITLAB, key: "used" }) };
			expect(buttons("access", facts)).toEqual([]);
			expect(buttons("access", { ...facts, ci: NOT_PROVEN })).toEqual([
				"Remove",
			]);
		}
	});
});

describe("a link to a repository of the list", () => {
	const WAITS = stepsOf(HELD);
	const REMOVED = stepsOf({ access: "removed" });
	const ends = (facts: Partial<Case>, full_name: string, link?: Link) =>
		linkEnds(readsOf(facts), { full_name, ...(link ? { link } : {}) }).map(
			({ label, name, end }) => `${label}: ${name} ${end}`,
		);
	const UNLINKED = "GitHub: acme/old unlinked";
	const RESTARTED = "Setup: acme/widgets restarted";

	// Kills a setup that starts again with no question, one said to start again
	// that goes on, and an end of the CI access, which no link brings.
	test.each<[string, Partial<Case>, string, Link | undefined, string[]]>([
		["another one", { steps: REMOVED }, "acme/gateway", "change", [RESTARTED]],
		[
			"another one, after Remove",
			{ steps: REMOVED },
			"acme/gateway",
			"refused",
			[RESTARTED],
		],
		[
			"another one beside a link",
			{ github: linkTo("acme/old"), steps: WAITS },
			"acme/gateway",
			"change",
			[UNLINKED, RESTARTED],
		],
		[
			"another one that has the link",
			{ github: linkTo("acme/gateway"), steps: REMOVED },
			"acme/gateway",
			"change",
			[RESTARTED],
		],
		["the setup's own", { steps: REMOVED }, "acme/widgets", "own", []],
		["the setup's own, renamed", { steps: REMOVED }, "acme/new", "own", []],
		[
			"the setup's own, after Remove",
			{ steps: REMOVED },
			"acme/widgets",
			"refused",
			[],
		],
		[
			"the setup's own in another case",
			{ steps: REMOVED },
			"Acme/Widgets",
			"change",
			[],
		],
		[
			"the setup's own beside the link of the holder",
			{ github: linkTo("acme/old"), steps: WAITS },
			"acme/widgets",
			"change",
			[UNLINKED],
		],
		[
			"the holder, while the setup's own waits",
			{ github: linkTo("acme/old"), steps: WAITS },
			"acme/old-renamed",
			undefined,
			[],
		],
		// The list is from before the setup's own one had to wait.
		[
			"the linked one, which the list does not have as the holder",
			{ github: linkTo("acme/old"), steps: WAITS },
			"Acme/Old",
			"change",
			[],
		],
		// The list is from before Change repository, which gave the setup's own one the project.
		[
			"the last holder, which the list still has as the holder",
			{ steps: REMOVED },
			"acme/old",
			undefined,
			[RESTARTED],
		],
		["one with no setup", {}, "acme/plain", undefined, []],
		[
			"one with no setup, after Remove",
			{ github: linkTo("acme/old") },
			"acme/plain",
			"refused",
			[UNLINKED],
		],
		[
			"one beside a setup on GitLab",
			{ steps: stepsOf(GITLAB) },
			"acme/plain",
			undefined,
			[],
		],
	])("%s ends what it ends", (_, facts, full_name, link, expected) => {
		expect(ends(facts, full_name, link)).toEqual(expected);
	});

	// Kills a link of the holder that ends the wait of the setup's own one, with a
	// CI access that nobody asked for, and a setup that gets none.
	test.each<[string, Partial<Case>, string, Link | undefined, boolean]>([
		["the setup's own", { steps: REMOVED }, "acme/widgets", "own", true],
		["another one", { steps: REMOVED }, "acme/gateway", "change", true],
		[
			"the one that waits",
			{ github: linkTo("acme/old"), steps: WAITS },
			"acme/widgets",
			"change",
			true,
		],
		[
			"a third one, while the setup's own waits",
			{ github: linkTo("acme/old"), steps: WAITS },
			"acme/gateway",
			"change",
			true,
		],
		["the holder", { steps: WAITS }, "acme/old", undefined, false],
		[
			"the holder under a new name",
			{ github: linkTo("acme/old"), steps: WAITS },
			"acme/old-renamed",
			undefined,
			false,
		],
		[
			"the linked one, while the setup's own waits",
			{ github: linkTo("acme/old"), steps: WAITS },
			"Acme/Old",
			"change",
			false,
		],
		["one with no setup", {}, "acme/plain", undefined, false],
		[
			"one beside a setup on GitLab",
			{ steps: stepsOf(GITLAB) },
			"acme/plain",
			undefined,
			false,
		],
	])(
		"%s gets CI access with its link: %#",
		(_, facts, name, link, expected) => {
			const repository = { full_name: name, ...(link ? { link } : {}) };
			expect(linkGrants(readsOf(facts), repository)).toBe(expected);
		},
	);

	const holder = (facts: Partial<Case>, full_name: string, link?: Link) =>
		holderOf(readsOf(facts), { full_name, ...(link ? { link } : {}) }, AT);

	// Kills a link that the API refuses, sent since the list is older than the CI
	// access, and a refusal of the one repository that has it.
	test.each<[Link | undefined, string, string | undefined]>([
		["change", "acme/gateway", "acme/widgets"],
		["refused", "acme/gateway", "acme/widgets"],
		[undefined, "acme/gateway", "acme/widgets"],
		["own", "acme/widgets", undefined],
		// Under its new name, as the API knows by its ID.
		["own", "acme/gadgets", undefined],
		["refused", "acme/widgets", undefined],
		["change", "Acme/Widgets", undefined],
		[undefined, "acme/widgets", undefined],
	])("%s of %s meets the CI access of %s", (link, full_name, name) => {
		const facts = { ci: GRANTED, steps: stepsOf() };
		expect(holder(facts, full_name, link)?.name).toBe(name);
		// One that ran out keeps no repository from the project.
		const ended = { ...facts, ci: accessOf(UNUSED) };
		expect(holder(ended, full_name, link)).toBeUndefined();
	});

	// Kills the holder under a new name taken for another repository, and the
	// setup's own one linked while another one has the project.
	test("while another one has the project, it alone can be linked", () => {
		const facts = { ci: accessOf({}, "acme/old"), steps: WAITS };
		expect(holder(facts, "acme/old-renamed")).toBeUndefined();
		for (const link of ["own", "change", "refused"] as const) {
			expect(holder(facts, "acme/widgets", link)).toEqual({ name: "acme/old" });
		}
	});

	// Kills a link sent, or a name made up, while nobody has read the CI access.
	test("with the CI access unread, the API's word stands", () => {
		const facts = { ci: "failed", steps: REMOVED } as const;
		expect(holder(facts, "acme/gateway", "refused")).toEqual({
			name: undefined,
		});
		expect(holder(facts, "acme/gateway", "change")).toBeUndefined();
	});
});
type Link = "own" | "change" | "refused";

// Kills an end that Change repository does not name, and one of the repository
// that it changes to.
test("Change repository ends what another repository has", () => {
	const ends = (facts: Partial<Case>) =>
		changeEnds(readsOf(facts), "acme/widgets", AT).map(({ name }) => name);
	const ci = accessOf({}, "acme/old");
	expect(ends({ github: linkTo("acme/old"), ci })).toEqual([
		"acme/old",
		"acme/old",
	]);
	expect(ends({ github: "no_app", ci })).toEqual(["acme/old"]);
	expect(ends({ github: linkTo(), ci: GRANTED })).toEqual([]);
	expect(ends({ ci: accessOf(UNUSED, "acme/old") })).toEqual([]);
});

// Kills a repository on another host that Change repository offers, which the
// API refuses.
test("a repository that waits on another host has no Change repository", () => {
	const setup = { ...setupOf({ access: "other_repository" }) };
	const at = (server_github: boolean) =>
		row("setup", { steps: { setup: { ...setup, server_github } } });
	expect(at(true)?.actions?.[0]?.press).toBe("change");
	expect(at(false)).toBeUndefined();
});

// Kills a word for the same thing that the setup page says in another way.
test("each word is that of the setup page", () => {
	const wordOf = (step: string, facts: Parameters<typeof setupOf>[0]) => {
		const state = setupRowsOf(setupOf(facts), {
			slug: "widgets",
			members: "",
			acts: true,
			now: AT,
		}).find((row) => row.step === step)?.state;
		return state && "text" in state ? state.text : undefined;
	};
	for (const access of [
		"unused",
		"uninstalled",
		"owner_changed",
		"renamed",
		"suspended",
	] as const) {
		const steps = stepsOf({ access });
		expect(row("access", { ci: accessOf(UNUSED), steps })?.token?.text).toBe(
			wordOf("ci_access", { access }),
		);
	}
	for (const link of [
		"not linked",
		"administrator",
		"installed",
		"needs push",
	] as const) {
		// With a key and no access, no word of that page gives way to Not proven.
		const facts = { link, key: "used" } as const;
		expect(row("status", { steps: stepsOf(facts) })?.token?.text).toBe(
			wordOf("repository_linked", facts),
		);
	}
});
