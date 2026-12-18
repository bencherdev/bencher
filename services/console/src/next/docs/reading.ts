/** The heading a reader is in: the last one above the top third of the screen. */
export const currentHeading = (
	tops: readonly number[],
	viewport: number,
): number | undefined => {
	let current: number | undefined;
	for (const [index, top] of tops.entries()) {
		if (top > viewport / 3) {
			break;
		}
		current = index;
	}
	return current;
};
