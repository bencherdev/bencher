import { afterEach, expect, test, vi } from "vitest";
import type { JsonArtifact } from "../../types/bencher";
import type { Api } from "../api";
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
