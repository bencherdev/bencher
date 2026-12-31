const SORTS = ["stars", "runs", "last"] as const;

/** Makes the search, the chips, and the sort work on the cards that the server sent. */
export const controls = (doc: Document): void => {
	const byId = <T extends HTMLElement>(id: string) =>
		doc.getElementById(id) as T;
	const search = byId<HTMLInputElement>("dir-search");
	const sort = byId<HTMLSelectElement>("dir-sort");
	const chips = [
		...byId("dir-chips").querySelectorAll<HTMLButtonElement>("button"),
	];
	const grid = byId("dir-grid");
	const none = byId("dir-none");
	const count = byId("dir-count");
	const cards = [...grid.querySelectorAll<HTMLElement>("li")].map(
		(element) => ({
			element,
			category: element.dataset.category,
			text: [...element.querySelectorAll(".dir-name, .dir-about, .dir-title")]
				.map(({ textContent }) => textContent)
				.concat(element.dataset.words ?? "")
				.join(" ")
				.toLowerCase(),
		}),
	);
	let chosen = "";

	const narrow = () => {
		const words = search.value.toLowerCase().split(/\s+/);
		const found = cards.filter(({ text }) =>
			words.every((word) => text.includes(word)),
		);
		const within = (category: string) =>
			found.filter((card) => category === "" || card.category === category);
		for (const chip of chips) {
			const { category = "" } = chip.dataset;
			const { length } = within(category);
			const on = category === chosen;
			chip.setAttribute("aria-pressed", String(on));
			chip.toggleAttribute("data-on", on);
			chip.disabled = length === 0 && !on;
			(chip.querySelector("small") as HTMLElement).textContent = String(length);
		}
		const shown = new Set(within(chosen));
		for (const card of cards) {
			card.element.hidden = !shown.has(card);
		}
		none.hidden = shown.size > 0;
		return shown.size;
	};
	const change = () => {
		const shown = narrow();
		count.textContent = `${shown} ${shown === 1 ? "project" : "projects"}`;
	};
	const order = () => {
		const by = SORTS.find((each) => each === sort.value) ?? "stars";
		const value = ({ element }: (typeof cards)[number]) =>
			Number(element.dataset[by]);
		// The cards were sent by their stars, which settle a tie.
		grid.append(
			...cards
				.toSorted((a, b) => value(b) - value(a))
				.map(({ element }) => element),
		);
	};

	search.addEventListener("input", change);
	sort.addEventListener("change", order);
	for (const chip of chips) {
		chip.addEventListener("click", () => {
			const { category = "" } = chip.dataset;
			chosen = category === chosen ? "" : category;
			change();
		});
	}
	byId("dir-clear").addEventListener("click", () => {
		search.value = "";
		chosen = "";
		change();
		search.focus();
	});

	// What the reader typed before this ran, and the sort, which a browser can
	// bring back after a reload.
	if (search.value !== "") {
		narrow();
	}
	if (sort.value !== "stars") {
		order();
	}
};
