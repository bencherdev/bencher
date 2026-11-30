import init, { name_slug } from "bencher_valid";
import wasm from "bencher_valid/bencher_valid_bg.wasm?url";
import { createSignal } from "solid-js";

/** The slug the API makes for a new resource of this trimmed name when that slug is free; nothing for no name. */
export type SlugRule = (name: string) => string | undefined;

let loading: Promise<SlugRule> | undefined;

const load = (): Promise<SlugRule> =>
	(loading ??= init({ module_or_path: wasm }).then(() => (name: string) => {
		const trimmed = name.trim();
		return trimmed ? name_slug(trimmed) : undefined;
	}));

/** The API's slug rule once its code has loaded; until then, or if it fails, nothing. */
export const useSlugRule = () => {
	const [rule, setRule] = createSignal<SlugRule>();
	load().then(
		(loaded) => setRule(() => loaded),
		() => {},
	);
	return rule;
};
