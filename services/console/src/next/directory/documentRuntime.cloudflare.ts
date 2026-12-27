// @ts-expect-error The Worker has this module, whose types are not installed.
import { env } from "cloudflare:workers";
import { DOCUMENT_KEY } from "./document";

/** How long a Cloudflare location may keep what it read, in seconds. */
const CACHE_TTL = 300;

/** The text of the document that the last refresh wrote to Workers KV, which production alone has. */
export const readStored = async (): Promise<string | undefined> => {
	const { EXPLORE } = env as {
		EXPLORE?: {
			get: (
				key: string,
				options: { cacheTtl: number },
			) => Promise<string | null>;
		};
	};
	return (
		(await EXPLORE?.get(DOCUMENT_KEY, { cacheTtl: CACHE_TTL })) ?? undefined
	);
};
