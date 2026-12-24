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

/** What to read. */
interface Asked {
	profile: StoredProfile;
	base: StoredProfile | undefined;
	/** Whether the base is drawn alone where the profile never will be. */
	baseAlone: boolean;
}

/** Reads a stored profile, and the base to compare it with, which the profile is drawn without when it does not load. It rejects for the profile's own bytes, for the base's where only it can be drawn and another try may bring them, and for `signal`. */
export const openStored = async (
	api: Api,
	slug: string,
	{ profile, base, baseAlone }: Asked,
	signal: AbortSignal,
): Promise<Opened> => {
	const asked = new Map<StoredProfile, Promise<Blob>>();
	const bytes = (stored: StoredProfile) => {
		const { report, artifact } = stored;
		const path = `/v0/projects/${encodeURIComponent(slug)}/reports/${report}/artifacts/${artifact.uuid}`;
		const file =
			asked.get(stored) ??
			api
				.get(path, signal, (response) => response.blob())
				.then(({ data }) => data);
		asked.set(stored, file);
		return file;
	};
	const open = async (
		profile: StoredProfile,
		base?: StoredProfile,
	): Promise<Opened> => {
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
		let undrawn = other;
		if (typeof undrawn !== "string") {
			const opened = await readProfile({ profile: own, base: undrawn }, signal);
			if (!(undrawn && isTooSlow(opened))) {
				return opened;
			}
			// Without its base, the profile may take less than the limit.
			undrawn = "too-slow";
		}
		const opened = await readProfile({ profile: own, base: undefined }, signal);
		return "flame" in opened ? { ...opened, base: undrawn } : opened;
	};
	/** The base in the profile's place, with why the profile is not drawn and how its command ended. */
	const openBase = async (
		profile: Undrawn,
		exitCode?: number,
	): Promise<Opened | undefined> => {
		if (!(base && baseAlone)) {
			return undefined;
		}
		const alone = await open(base).catch((error): undefined => {
			signal.throwIfAborted();
			if (missingOf(error) === "network") {
				throw new BaseNotLoaded();
			}
		});
		return (
			alone && {
				...("flame" in alone
					? { flame: alone.flame, profile }
					: { refusal: alone.refusal }),
				exitCode,
				baseExitCode: alone.exitCode,
			}
		);
	};
	try {
		const opened = await open(profile, base);
		if ("flame" in opened) {
			return opened;
		}
		const { refusal, exitCode } = opened;
		const alone = await openBase(refusal, exitCode);
		return alone && "flame" in alone ? alone : { ...opened, ...alone, refusal };
	} catch (error) {
		const missing = missingOf(error);
		const alone =
			missing === "evicted" || missing === "gone"
				? await openBase(missing)
				: undefined;
		if (!(alone && "flame" in alone)) {
			throw error;
		}
		return alone;
	}
};

/** The base alone can be drawn, and did not load. */
export class BaseNotLoaded extends Error {}

const isTooSlow = (opened: Opened) =>
	"refusal" in opened && opened.refusal === "too-slow";

/** A file past the limit is never drawn, so it is not downloaded. */
const isTooLarge = ({ artifact }: StoredProfile) =>
	artifact.size > LIMITS.compressed;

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
