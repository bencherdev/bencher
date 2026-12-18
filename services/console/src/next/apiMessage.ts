/** The line the API ends each coded error's message with: its code's page. */
const DOCS_LINE =
	/\nDocs: https:\/\/bencher\.dev\/docs\/reference\/errors\/[a-z0-9_]+\/$/;

/**
 * The message of an API error body, without the line that names its code's
 * page: the console shows the message in its own words and place.
 */
export const messageOf = (body: string): string | undefined => {
	try {
		const message: unknown = JSON.parse(body)?.message;
		return typeof message === "string"
			? message.replace(DOCS_LINE, "")
			: undefined;
	} catch {
		return undefined;
	}
};
