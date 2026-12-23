/** A heading's id from its English text: lowercase words joined by hyphens. */
export const headingId = (text: string) =>
	text
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, "-")
		.replace(/^-|-$/g, "");
