/** Where the browser keeps the quickstart's harness, as the adapter's name. */
export const ADAPTER_KEY = "BENCHER_ADAPTER";

/**
 * The quickstart's harness, before its first paint: the one a link's
 * `?adapter=` names, else the one the reader chose, and the `bencher run`
 * command that follows it. The quickstart inlines its source after its
 * markup; the docs' script runs it again after a choice.
 */
export const paintHarness = (
	doc: Document,
	storage: Pick<Storage, "getItem"> | undefined,
	key: string,
): void => {
	let stored: string | null = null;
	try {
		stored = storage?.getItem(key) ?? null;
	} catch {}
	const adapter =
		new URLSearchParams(doc.location?.search).get("adapter") ?? stored ?? "";
	for (const group of doc.querySelectorAll("[data-adapter-group]")) {
		const options = ([...group.children] as HTMLElement[]).filter(
			(option) => option.dataset?.adapter !== undefined,
		);
		const chosen =
			options.find((option) => option.dataset.adapter === adapter) ??
			options.find((option) => option.dataset.adapter === "");
		for (const option of options) {
			option.hidden = option !== chosen;
		}
	}
	for (const choice of doc.querySelectorAll<HTMLElement>(
		"[data-adapter-choice]",
	)) {
		if (choice.dataset.adapterChoice) {
			choice.setAttribute(
				"aria-pressed",
				String(choice.dataset.adapterChoice === adapter),
			);
		}
	}
};
