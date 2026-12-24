import type {
	JsonChangepointProfile,
	JsonStepProfile,
	MissingStepProfileReason,
} from "../../types/bencher";
import type { View } from "../profile/changes";
import ProfileSection, { type Side } from "../profile/ProfileSection";
import { PROFILE_ID } from "../profile/view";

/** The profile after a changepoint's step against the one before it, or the only one there is. */
const StepProfile = (props: {
	ref: (section: HTMLElement) => void;
	profile: JsonChangepointProfile;
	zoom: string | undefined;
	onZoomChange: (zoom: string | undefined) => void;
	view: View;
	onViewChange: (view: View) => void;
}) => (
	<ProfileSection
		id={PROFILE_ID}
		ref={props.ref}
		profile={props.profile.after ?? props.profile.before}
		base={props.profile.after ? props.profile.before : undefined}
		baseAlone
		sides={() => [
			sideOf("Before", props.profile.before, props.profile.missing_before),
			sideOf("After", props.profile.after, props.profile.missing_after),
		]}
		names={{
			profile: props.profile.after ? nameOf("After") : nameOf("Before"),
			base: nameOf("Before"),
		}}
		zoom={props.zoom}
		onZoomChange={props.onZoomChange}
		view={props.view}
		onViewChange={props.onViewChange}
	/>
);

export default StepProfile;

type Place = "Before" | "After";

const nameOf = (place: Place) => `The profile ${place.toLowerCase()} the step`;

const sideOf = (
	place: Place,
	profile: JsonStepProfile | undefined,
	missing: `${MissingStepProfileReason}` | undefined,
): Side => {
	if (profile) {
		return { label: place, report: profile.report, version: profile.version };
	}
	return missing === "evicted"
		? `${nameOf(place)} was evicted`
		: missing === "never_taken"
			? `No profile ${place.toLowerCase()} the step`
			: `${nameOf(place)} was not found`;
};
