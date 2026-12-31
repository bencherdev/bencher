/** A text's inline code, in order. */
export const marksOf = (text: string) =>
	[...text.matchAll(/`([^`]+)`/g)].map(([, code]) => code).sort();
