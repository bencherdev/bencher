/** What the profile that Bencher took is called, by its heading and the links to it. */
export const WHOLE_RUN = "Profile of the whole run";

/** Where a page draws its profile, and where the links to it lead. */
export const PROFILE_ID = "profile";

/** What a page's URL holds of the profile it draws. */
export interface ProfileView {
	/** The artifact drawn; the profile of the whole run when absent. */
	file?: string | undefined;
	/** The path of the zoomed frame; the whole profile when absent. */
	frame?: string | undefined;
	/** Whether it is compared with its base by share of the time, not by time. */
	share?: boolean | undefined;
}

export const parseProfileView = (params: URLSearchParams): ProfileView => ({
	file: params.get("profile") || undefined,
	frame: params.get("frame") || undefined,
	share: params.get("compare") === "share",
});

/** The search string for a view, empty for the whole of the run's own profile and without a leading `?`. */
export const profileViewSearch = ({
	file,
	frame,
	share,
}: ProfileView): string => {
	const params = new URLSearchParams();
	if (file) {
		params.set("profile", file);
	}
	if (frame) {
		params.set("frame", frame);
	}
	if (share) {
		params.set("compare", "share");
	}
	return params.toString();
};

/** What a reader scrolls a page with, a press on its scrollbar included. */
export const INPUTS = ["wheel", "touchmove", "keydown", "pointerdown"] as const;
