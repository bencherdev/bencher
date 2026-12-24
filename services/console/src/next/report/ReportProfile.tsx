import type { JsonBaseProfile, MissingBaseReason } from "../../types/bencher";
import ProfileSection, {
	type ProfileSectionProps,
	type Side,
} from "../profile/ProfileSection";
import { PROFILE_ID } from "../profile/view";

/** A profile of a report, against the base it names where it draws one. */
const ReportProfile = (
	props: Omit<ProfileSectionProps, "id" | "base" | "baseAlone" | "sides"> & {
		base?: JsonBaseProfile | undefined;
		/** Why it has no base, where one was looked for. */
		missingBase?: `${MissingBaseReason}` | undefined;
	},
) => (
	<ProfileSection
		{...props}
		id={PROFILE_ID}
		sides={(isDrawn) => (isDrawn ? against(props.base, props.missingBase) : [])}
	/>
);

export default ReportProfile;

const against = (
	base: JsonBaseProfile | undefined,
	missing: `${MissingBaseReason}` | undefined,
): readonly Side[] => {
	if (!base) {
		return missing ? [NO_BASE[missing]] : [];
	}
	const { report, branch } = base;
	return [
		{
			label: "Against",
			report,
			branch: branch.name,
			version: branch.head.version,
		},
	];
};

const NO_BASE: Readonly<Record<`${MissingBaseReason}`, string>> = {
	none_at_start_point: "No profile at or before the start point",
	none_before: "No earlier profile on this branch",
	evicted: "The base was evicted",
	other: "No base",
};
