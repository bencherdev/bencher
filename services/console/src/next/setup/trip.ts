/** What a link state names, read but not verified: only the API trusts it. */
export interface Trip {
	project: string;
	/** Whether the project's setup page started it. */
	setup: boolean;
}

export const tripOf = (state: string | undefined): Trip | undefined => {
	try {
		const claims = JSON.parse(
			atob(state?.split(".")[1]?.replace(/-/g, "+").replace(/_/g, "/") ?? ""),
		);
		return typeof claims?.project === "string"
			? { project: claims.project, setup: claims.setup === true }
			: undefined;
	} catch {
		return undefined;
	}
};
