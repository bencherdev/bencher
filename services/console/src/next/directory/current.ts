import repository from "./document.json";
import { DOCUMENT, type ExploreDocument, readDocument } from "./document";
import { readStored } from "./documentRuntime";

/** What the last refresh wrote, or the repository's document where that cannot be read. */
export const currentDocument = async (): Promise<ExploreDocument> =>
	readDocument(await readStored().catch(() => undefined)) ??
	DOCUMENT.parse(repository);
