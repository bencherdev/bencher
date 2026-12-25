import { afterEach, expect, test, vi } from "vitest";
import type { JsonArtifact } from "../../types/bencher";
import { type Api, ApiError } from "../api";
import type { Flame } from "./flame";
import type { Opened } from "./open";
import { readProfile } from "./read";
import { openStored } from "./stored";

vi.mock("./read");

afterEach(() => vi.resetAllMocks());

const [OWN, BASE] = ["own", "base"];
const stored = (uuid: string) => ({
	report: uuid,
	artifact: { uuid, size: 1 } as JsonArtifact,
});
/** Each file holds its own name. */
const api = {
	get: async (path: string) => ({
		data: new Blob([path.split("/").at(-1) ?? ""]),
		headers: new Headers(),
	}),
} as unknown as Api;

// Kills a profile said to be too slow to draw where only the 2 together are, and
// a base that then takes the place of the profile it is the base of.
test.each<[string, string[], Opened]>([
	["only both together", [], { flame: OWN, base: "too-slow" } as never],
	[
		"the profile alone too",
		[OWN],
		{ flame: BASE, profile: "too-slow" } as never,
	],
	["each of them", [OWN, BASE], { refusal: "too-slow" }],
])("reads what it can when %s take too long", async (_, slow, expected) => {
	vi.mocked(readProfile).mockImplementation(async ({ profile, base }) => {
		const name = await profile.text();
		return base || slow.includes(name)
			? { refusal: "too-slow" }
			: { flame: name as unknown as Flame };
	});
	const opened = await openStored(
		api,
		"hashbrown",
		{ profile: stored(OWN), base: stored(BASE), baseAlone: true },
		new AbortController().signal,
	);
	expect(opened).toEqual(expected);
});

// Kills the exit code of a command whose profile the base takes the place of, one
// that then reads as the base's own, and the base's lost where neither is drawn.
test.each<[string, Opened, Opened]>([
	[
		"in its place",
		{ flame: BASE as unknown as Flame, exitCode: 139 },
		{
			flame: BASE as unknown as Flame,
			profile: "empty",
			exitCode: 3,
			baseExitCode: 139,
		},
	],
	[
		"no more than it",
		{ refusal: "empty", exitCode: 139 },
		{ refusal: "empty", exitCode: 3, baseExitCode: 139 },
	],
])(
	"says how both commands ended with the base drawn %s",
	async (_, alone, expected) => {
		vi.mocked(readProfile).mockImplementation(async ({ profile }) =>
			(await profile.text()) === OWN
				? { refusal: "empty", exitCode: 3 }
				: alone,
		);
		const opened = await openStored(
			api,
			"hashbrown",
			{ profile: stored(OWN), base: stored(BASE), baseAlone: true },
			new AbortController().signal,
		);
		expect(opened).toEqual(expected);
	},
);

// Kills the base's own reason in the place of the one for the profile, which is
// what the reader asked for.
test("says that the profile is gone where its base has no samples", async () => {
	const gone = new ApiError(404, "not_found", "");
	vi.mocked(readProfile).mockResolvedValue({ refusal: "empty" });
	const opened = openStored(
		{
			get: (path: string) =>
				path.endsWith(OWN) ? Promise.reject(gone) : api.get(path),
		} as unknown as Api,
		"hashbrown",
		{ profile: stored(OWN), base: stored(BASE), baseAlone: true },
		new AbortController().signal,
	);
	await expect(opened).rejects.toBe(gone);
});
