/**
 * A failure in words of the refresh's own. Only its message is ever a reason:
 * another error's can quote a request's header, and so its token.
 */
export class Unread extends Error {
	constructor(
		message: string,
		readonly status?: number,
	) {
		super(message);
	}
}

export const reasonOf = (error: unknown): string => {
	if (error instanceof Unread) {
		return error.message;
	}
	return error instanceof Error ? error.name : "Unknown error";
};

const TIMEOUT = 60_000;

interface Request<T> extends RequestInit {
	/** What a reason calls the service, instead of the request's path. */
	name?: string;
	/** Reads the answer, as JSON by default. */
	read?: (response: Response) => Promise<T>;
}

/** What a request answers with; a refusal is an error. */
export const answerOf = async <T>(
	fetch: typeof globalThis.fetch,
	url: string,
	{
		name = new URL(url).pathname,
		read = (response) => response.json(),
		...init
	}: Request<T> = {},
): Promise<T> => {
	try {
		const response = await fetch(url, {
			...init,
			signal: AbortSignal.timeout(TIMEOUT),
		});
		if (!response.ok) {
			throw new Unread(`${name} answered ${response.status}`, response.status);
		}
		return await read(response);
	} catch (error) {
		throw error instanceof Unread
			? error
			: new Unread(`${name} did not answer: ${reasonOf(error)}`);
	}
};
