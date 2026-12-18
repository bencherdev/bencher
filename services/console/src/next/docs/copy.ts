/** Each code block's copy control copies the code shown, as the reader sees it. */
export const copies = () => {
	document.addEventListener("click", async (event) => {
		const button = (event.target as Element).closest<HTMLElement>(
			"[data-copy]",
		);
		const block = button?.closest(".dz-code");
		const code = [...(block?.querySelectorAll("pre") ?? [])].find(
			(pre) => !pre.closest("[hidden]"),
		);
		if (!(button && code)) {
			return;
		}
		try {
			await navigator.clipboard.writeText(code.textContent ?? "");
		} catch {
			return;
		}
		// The label says Copied in the page's language for a moment.
		const label = button.querySelector<HTMLElement>(".dz-copy-label");
		const was = label?.textContent;
		button.dataset.copied = "";
		if (label?.dataset.copied) {
			label.textContent = label.dataset.copied;
		}
		setTimeout(() => {
			delete button.dataset.copied;
			if (label && was) {
				label.textContent = was;
			}
		}, 2_000);
	});
};
