import type { JsonArtifact } from "../../types/bencher";
import { type Api, ApiError } from "../api";
import { LIMITS } from "./limits";
import type { Opened, Undrawn } from "./open";
import { readProfile } from "./read";

/** A profile stored with a report. */
export interface StoredProfile {
	report: string;
	artifact: JsonArtifact;
}

/** Why the bytes of a profile are not here. */
export type Missing = "evicted" | "forbidden" | "gone" | "network";

/** Reads a stored profile, and the base to compare it with, which the profile is drawn without when it does not load. It rejects for the profile's own bytes and for `signal`. */
export const openStored = async (
	api: Api,
	slug: string,
	profile: StoredProfile,
	base: StoredProfile | undefined,
	signal: AbortSignal,
): Promise<Opened> => {
	const bytes = async ({ report, artifact }: StoredProfile) => {
		const path = `/v0/projects/${encodeURIComponent(slug)}/reports/${report}/artifacts/${artifact.uuid}`;
		return (await api.get(path, signal, (response) => response.blob())).data;
	};
	// A file past the limit is never drawn, so it is not downloaded.
	const isTooLarge = ({ artifact }: StoredProfile) =>
		artifact.size > LIMITS.compressed;
	if (isTooLarge(profile)) {
		return { refusal: "too-large" };
	}
	const [own, other] = await Promise.all([
		bytes(profile),
		base &&
			(isTooLarge(base)
				? ("too-large" as const)
				: bytes(base).catch(undrawnFor)),
	]);
	if (typeof other !== "string") {
		return readProfile({ profile: own, base: other }, signal);
	}
	const opened = await readProfile({ profile: own, base: undefined }, signal);
	return "flame" in opened ? { ...opened, base: other } : opened;
};

/** Why a base whose bytes did not come is not drawn. */
const undrawnFor = (error: unknown): Undrawn => {
	const missing = missingOf(error);
	return missing === "evicted" || missing === "gone" ? missing : "failed";
};

/** What a request for a profile's bytes failed for. */
export const missingOf = (error: unknown): Missing => {
	if (!(error instanceof ApiError)) {
		return "network";
	}
	if (error.status === 410) {
		return "evicted";
	}
	return error.kind === "forbidden"
		? "forbidden"
		: error.kind === "not_found"
			? "gone"
			: "network";
};
