import Dialog from "@bencherdev/ui/Dialog";
import {
	For,
	Show,
	createMemo,
	createResource,
	createSignal,
	createUniqueId,
	onCleanup,
} from "solid-js";
import {
	agents,
	all,
	close,
	concepts,
	getStarted,
	guides,
	harnessesTab,
	learn,
	results,
	sectionFilter,
} from "../labels";
import {
	Language,
	reference,
	search,
	searchError,
	searchNoResults,
	searchPlaceholder,
} from "../../../i18n/ui";

export interface SearchHit {
	/** The section's path on this site, with its heading's id. */
	path: string;
	title: string;
	heading?: string;
	section: string;
	snippet: string;
}

/** The chips that narrow a search, by the section each names. */
const SECTIONS: readonly { id: string; label: (lang: Language) => string }[] = [
	{ id: "start", label: getStarted },
	{ id: "guides", label: guides },
	{ id: "concepts", label: concepts },
	{ id: "harnesses", label: harnessesTab },
	{ id: "reference", label: reference },
	{ id: "api", label: () => "API" },
	{ id: "agents", label: agents },
	{ id: "learn", label: learn },
];

/** How long typing pauses before the search asks. */
const PAUSE = 150;

const pageLanguage = (): Language =>
	Object.values(Language).find(
		(lang) => lang === document.documentElement.lang,
	) ?? Language.en;

/** The search endpoint's best sections for a query, in the reader's locale. */
const ask = async (
	[query, section, lang]: readonly [string, string, Language],
	signal?: AbortSignal,
): Promise<SearchHit[]> => {
	const params = new URLSearchParams({ q: query, lang, limit: "12" });
	if (section) {
		params.set("section", section);
	}
	const response = await fetch(`/.well-known/search?${params}`, {
		headers: { Accept: "application/json" },
		signal,
	});
	if (!response.ok) {
		throw new Error(`search answered ${response.status}`);
	}
	return ((await response.json()) as { hits: SearchHit[] }).hits;
};

/** A hit's text with each of the query's words marked where it starts a word. */
export const marked = (text: string, query: string) => {
	const words = query
		.toLowerCase()
		.split(/[^\p{L}\p{N}_]+/u)
		.filter((word) => word.length > 1);
	if (words.length === 0) {
		return [{ text, mark: false }];
	}
	const pattern = new RegExp(
		`(${words.map((word) => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|")})`,
		"giu",
	);
	// A split on a capturing pattern puts each match at an odd index.
	return text
		.split(pattern)
		.map((part, index) => ({ text: part, mark: index % 2 === 1 }))
		.filter((part) => part.text);
};

/**
 * Search, over the page: a query, the chips that narrow it to a section, and
 * the best sections, grouped by section. The arrow keys move through the
 * results and Enter opens one.
 */
const SearchDialog = (props: { onClose: () => void }) => {
	const lang = pageLanguage();
	const heading = createUniqueId();
	const list = createUniqueId();
	const [query, setQuery] = createSignal("");
	const [asked, setAsked] = createSignal("");
	const [section, setSection] = createSignal("");
	const [active, setActive] = createSignal(0);
	let timer: ReturnType<typeof setTimeout> | undefined;
	onCleanup(() => clearTimeout(timer));
	const type = (value: string) => {
		setQuery(value);
		clearTimeout(timer);
		timer = setTimeout(() => setAsked(value.trim()), PAUSE);
	};
	const [hits] = createResource(
		() => (asked() ? ([asked(), section(), lang] as const) : undefined),
		(source) => ask(source),
	);
	const shown = createMemo(() => (hits.error ? [] : (hits.latest ?? [])));
	const groups = createMemo(() => {
		const order = SECTIONS.map(({ id }) => id);
		const bySection = new Map<string, { hit: SearchHit; index: number }[]>();
		for (const [index, hit] of shown().entries()) {
			bySection.set(hit.section, [
				...(bySection.get(hit.section) ?? []),
				{ hit, index },
			]);
		}
		return [...bySection.entries()].sort(
			([a], [b]) => order.indexOf(a) - order.indexOf(b),
		);
	});
	// The results in the order they are drawn, which the arrow keys follow.
	const drawn = createMemo(() =>
		groups().flatMap(([, entries]) => entries.map(({ hit }) => hit)),
	);
	// Enter follows the active result's own link, as a click on it would.
	const open = () => document.getElementById(`${list}-${active()}`)?.click();
	const keys = (event: KeyboardEvent) => {
		const count = drawn().length;
		if (event.key === "ArrowDown" && count) {
			event.preventDefault();
			setActive((active() + 1) % count);
		} else if (event.key === "ArrowUp" && count) {
			event.preventDefault();
			setActive((active() - 1 + count) % count);
		} else if (event.key === "Enter") {
			event.preventDefault();
			open();
		}
	};
	const label = (id: string) =>
		SECTIONS.find((each) => each.id === id)?.label(lang) ?? id;
	return (
		<Dialog
			class="dz-search"
			aria-labelledby={heading}
			onDismiss={props.onClose}
		>
			<h2 id={heading} class="sr-only">
				{search(lang)}
			</h2>
			<div class="dz-search-in">
				<svg
					class="ui-icon"
					viewBox="0 0 24 24"
					fill="none"
					stroke="currentColor"
					stroke-width="2"
					stroke-linecap="round"
					stroke-linejoin="round"
					aria-hidden="true"
				>
					<circle cx="11" cy="11" r="7" />
					<path d="M20 20l-3.5-3.5" />
				</svg>
				<input
					type="search"
					role="combobox"
					aria-expanded={drawn().length > 0}
					aria-controls={list}
					aria-activedescendant={
						drawn().length > 0 ? `${list}-${active()}` : undefined
					}
					aria-label={search(lang)}
					placeholder={searchPlaceholder(lang)}
					autocomplete="off"
					spellcheck={false}
					value={query()}
					onInput={(event) => {
						setActive(0);
						type(event.currentTarget.value);
					}}
					onKeyDown={keys}
				/>
				<button
					type="button"
					class="ui-button"
					data-variant="ghost"
					data-icon-only
					aria-label={close(lang)}
					onClick={() => props.onClose()}
				>
					<svg
						class="ui-icon"
						viewBox="0 0 24 24"
						fill="none"
						stroke="currentColor"
						stroke-width="2"
						stroke-linecap="round"
						aria-hidden="true"
					>
						<path d="M6 6l12 12M18 6L6 18" />
					</svg>
				</button>
			</div>
			{/* biome-ignore lint/a11y/useSemanticElements: a row of toggle chips, not a form's fieldset */}
			<div
				class="dz-search-chips"
				role="group"
				aria-label={sectionFilter(lang)}
			>
				<For
					each={[
						{ id: "", text: all(lang) },
						...SECTIONS.map(({ id }) => ({ id, text: label(id) })),
					]}
				>
					{(chip) => (
						<button
							type="button"
							class="ui-chip"
							data-on={section() === chip.id ? "" : undefined}
							aria-pressed={section() === chip.id}
							onClick={() => {
								setActive(0);
								setSection(chip.id);
							}}
						>
							{chip.text}
						</button>
					)}
				</For>
			</div>
			<div
				class="dz-search-res"
				id={list}
				role="listbox"
				aria-label={results(lang)}
			>
				<For each={groups()}>
					{([id, entries]) => (
						// biome-ignore lint/a11y/useSemanticElements: a listbox's group of options, which a fieldset cannot be
						<div role="group" aria-label={label(id)}>
							<div class="dz-eyebrow">{label(id)}</div>
							<For each={entries}>
								{({ hit }) => {
									const at = () => drawn().indexOf(hit);
									return (
										<a
											id={`${list}-${at()}`}
											role="option"
											aria-selected={at() === active()}
											class="dz-hit"
											href={hit.path}
											onPointerMove={() => setActive(at())}
										>
											<b>{hit.title}</b>
											<Show when={hit.heading}>
												<span class="dz-hit-where">{hit.heading}</span>
											</Show>
											<span class="dz-hit-text">
												<For each={marked(hit.snippet, asked())}>
													{(part) =>
														part.mark ? <mark>{part.text}</mark> : part.text
													}
												</For>
											</span>
										</a>
									);
								}}
							</For>
						</div>
					)}
				</For>
				<Show when={asked() && !hits.loading && drawn().length === 0}>
					<p class="dz-search-empty" role="status">
						{hits.error ? searchError(lang) : searchNoResults(lang, asked())}
					</p>
				</Show>
			</div>
		</Dialog>
	);
};

export default SearchDialog;
