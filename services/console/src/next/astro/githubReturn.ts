/** Where the GitHub return page's first script keeps GitHub's code, state, and what it did: the page's memory, never its URL. */
export const RETURN_KEY = "BENCHER_GITHUB_RETURN";

/** What the return page took from its URL, once: a second take finds nothing. */
export const takeGitHubReturn = (memory: object = window) => {
	const kept = Reflect.get(memory, RETURN_KEY) as
		| { code?: unknown; state?: unknown; action?: unknown }
		| undefined;
	Reflect.deleteProperty(memory, RETURN_KEY);
	return {
		code: typeof kept?.code === "string" ? kept.code : undefined,
		state: typeof kept?.state === "string" ? kept.state : undefined,
		/** `request` when an administrator must approve the app first, and `install` or `update` once the app is there. */
		action: typeof kept?.action === "string" ? kept.action : undefined,
	};
};
