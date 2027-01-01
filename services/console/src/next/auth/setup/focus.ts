import { createEffect, on } from "solid-js";

type Place = HTMLElement | null | undefined;

/**
 * Keep a keyboard's place through a press. A press turns every control off, and
 * its answer can take the pressed one away, and either loses the focus. So once
 * `busy` is over, the first of the press's places that can have the focus gets
 * it, unless the person has moved it meanwhile. A control that the answer took
 * away is still off. `first` has the places for a
 * press in what this took the place of.
 */
export const createPress = (
	busy: () => boolean,
	first: () => Place[] = () => [],
) => {
	let pressed: HTMLElement | undefined;
	let places: (() => Place[]) | undefined = first;
	createEffect(
		on(busy, (busy) => {
			if (busy) {
				return;
			}
			const { activeElement } = document;
			if (activeElement === document.body || activeElement === pressed) {
				places?.()
					.find((place) => place && !place.matches(":disabled"))
					?.focus();
			}
			pressed = undefined;
			places = undefined;
		}),
	);
	return (
		event: MouseEvent,
		work: () => void,
		next: (button: HTMLElement) => Place[] = (button) => [button],
	) => {
		const button = event.currentTarget as HTMLElement;
		pressed = button;
		places = () => next(button);
		work();
	};
};
