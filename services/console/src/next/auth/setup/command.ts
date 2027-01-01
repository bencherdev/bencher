/** The command that starts a setup, or that finishes one with its code. */
export const initCommand = ({
	host,
	code,
}: {
	/** The API's URL, unless it is Bencher Cloud's, where the CLI goes by itself. */
	host?: string | undefined;
	code?: string | undefined;
}) =>
	[
		"bencher init",
		...(host === undefined ? [] : [`--host ${host}`]),
		...(code === undefined ? [] : [`--code ${code}`]),
	].join(" ");
