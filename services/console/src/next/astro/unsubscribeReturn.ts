/**
 * Where the unsubscribe page's first script keeps the token its link carried
 * in the fragment: the page's memory, never its address.
 */
export const UNSUBSCRIBE_RETURN_KEY = "BENCHER_UNSUBSCRIBE_RETURN";

/** The token the page's first script took from its address, once: a second take finds none. */
export const takeUnsubscribe = (
	memory: object = window,
): string | undefined => {
	const kept: unknown = Reflect.get(memory, UNSUBSCRIBE_RETURN_KEY);
	Reflect.deleteProperty(memory, UNSUBSCRIBE_RETURN_KEY);
	return typeof kept === "string" && kept ? kept : undefined;
};
