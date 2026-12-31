import { DOCUMENT_KEY } from "./document";
import { answerOf, Unread } from "./request";

/** Where a refresh reads the last document, and writes the next. */
export interface Store {
	read: () => Promise<string | undefined>;
	write: (text: string) => Promise<void>;
}

/**
 * The name that Wrangler gives the namespace of the binding `EXPLORE` when the
 * first deploy of the Worker `console` makes it (`wrangler.jsonc`).
 */
const NAMESPACE = "console-explore";

/** The Workers KV namespace that Bencher Cloud's page reads. */
export const cloudStore = ({
	fetch,
	accountId,
	token,
}: {
	fetch: typeof globalThis.fetch;
	accountId: string;
	token: string;
}): Store => {
	const namespaces = `https://api.cloudflare.com/client/v4/accounts/${accountId}/storage/kv/namespaces`;
	const request = {
		name: "Workers KV",
		headers: { Authorization: `Bearer ${token}` },
	};
	const value = async () => {
		const { result } = await answerOf<{
			result: { id: string; title: string }[];
		}>(fetch, `${namespaces}?per_page=100&order=title`, request);
		const found = result.find(({ title }) => title === NAMESPACE);
		if (!found) {
			throw new Unread(
				`Workers KV has no namespace ${NAMESPACE}: the first production deploy of the console makes it`,
			);
		}
		return `${namespaces}/${found.id}/values/${DOCUMENT_KEY}`;
	};
	return {
		read: async () => {
			const url = await value();
			try {
				return await answerOf(fetch, url, {
					...request,
					read: (response) => response.text(),
				});
			} catch (error) {
				// The namespace holds no document before the first refresh.
				if (error instanceof Unread && error.status === 404) {
					return undefined;
				}
				throw error;
			}
		},
		write: async (text) => {
			await answerOf(fetch, await value(), {
				...request,
				method: "PUT",
				body: text,
			});
		},
	};
};
