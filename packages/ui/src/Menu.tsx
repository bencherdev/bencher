import type { JSX } from "solid-js";
import { onCleanup, onMount, Show, splitProps } from "solid-js";
import Icon from "./Icon";
import { onScreen } from "./place";
import { watchSize } from "./resize";
import { TruncateChild } from "./Truncate";

export interface MenuProps extends JSX.HTMLAttributes<HTMLDivElement> {
	/** The menu's accessible name. */
	label: string;
	/** The control that opened the menu: focus returns to it, and a press on it is not outside. */
	anchor: HTMLElement | undefined;
	onClose: () => void;
	/** Above the items and outside the menu role, such as a search box. */
	header?: JSX.Element;
	/** `end` lines the menu up with its anchor's right edge. */
	align?: "start" | "end";
	/** How many choices the menu holds past the items shown, said in a last item that cannot be chosen. */
	more?: number | undefined;
}

const ITEMS = '[role^="menuitem"]:not([disabled])';

const COUNT = new Intl.NumberFormat("en-US");

/**
 * A menu anchored under the control that opened it; place both in an element
 * with `position: relative`. Where the screen has no room for it there, it
 * moves along its control until it is wholly on it, also as its size, the
 * window's, or the page's width changes. It takes the focus when it opens (the
 * search box, else the checked item, else the first) and scrolls itself into
 * view, the arrow keys, Home, and End move through its items, and Escape, Tab,
 * or a press outside close it. In a Sheet it opens in the flow, below its
 * control.
 */
const Menu = (props: MenuProps) => {
	const [local, rest] = splitProps(props, [
		"label",
		"anchor",
		"onClose",
		"header",
		"align",
		"more",
		"class",
		"children",
	]);
	let panel: HTMLDivElement | undefined;
	let list: HTMLDivElement | undefined;
	const items = () => [...(list?.querySelectorAll<HTMLElement>(ITEMS) ?? [])];

	const onKeyDown = (event: KeyboardEvent) => {
		const all = items();
		const at = all.indexOf(document.activeElement as HTMLElement);
		const focus = (index: number) => {
			event.preventDefault();
			all[(index + all.length) % all.length]?.focus();
		};
		switch (event.key) {
			case "Escape":
				event.preventDefault();
				local.onClose();
				return;
			case "Tab":
				local.onClose();
				return;
			case "ArrowDown":
				return focus(at + 1);
			case "ArrowUp":
				return focus(at < 0 ? -1 : at - 1);
			case "Home":
				return at < 0 ? undefined : focus(0);
			case "End":
				return at < 0 ? undefined : focus(-1);
		}
	};

	onMount(() => {
		// Delegated, so the search box in `header` steps into the items too.
		panel?.addEventListener("keydown", onKeyDown);
		const first =
			panel?.querySelector<HTMLElement>("input") ??
			list?.querySelector<HTMLElement>('[aria-checked="true"]') ??
			items()[0];
		if (panel) {
			onCleanup(keepOnScreen(panel));
		}
		first?.focus();
		panel?.scrollIntoView({ block: "nearest" });
		const outside = (event: PointerEvent) => {
			const target = event.target as Node;
			if (!(panel?.contains(target) || local.anchor?.contains(target))) {
				local.onClose();
			}
		};
		document.addEventListener("pointerdown", outside);
		onCleanup(() => document.removeEventListener("pointerdown", outside));
	});
	// Closed by a choice or a key, the focus would otherwise fall to the page.
	onCleanup(() => {
		if (panel?.contains(document.activeElement)) {
			local.anchor?.focus();
		}
	});

	return (
		<div
			ref={panel}
			class={local.class === undefined ? "ui-menu" : `ui-menu ${local.class}`}
			data-align={local.align ?? "start"}
			{...rest}
		>
			{local.header}
			<div ref={list} role="menu" aria-label={local.label} class="ui-menu-list">
				{local.children}
				<Show when={(local.more ?? 0) > 0}>
					<button type="button" role="menuitem" class="ui-menu-item" disabled>
						{COUNT.format(local.more ?? 0)} more
					</button>
				</Show>
			</div>
		</div>
	);
};

export default Menu;

/** Moves a menu along its control to where the screen has room for it, until the cleanup it returns. */
const keepOnScreen = (menu: HTMLElement) => {
	/** How far it stands from the place its control gives it. */
	let shift = 0;
	const place = () => {
		const { left, width } = menu.getBoundingClientRect();
		const at = left - shift;
		const to = onScreen(at, width, document.documentElement.clientWidth);
		return () => {
			shift = to - at;
			menu.style.translate = `${shift}px`;
		};
	};
	/** How much of its height is on the screen, and whether a resize brings it back into view. */
	let shown = Number.NEGATIVE_INFINITY;
	let kept = true;
	// Not once the reader scrolls it away, though a scroll that shows more of it is not that.
	const look = () => {
		const { top, bottom, height } = menu.getBoundingClientRect();
		const now = Math.min(bottom, innerHeight) - Math.max(top, 0);
		kept = now > Math.min(height, innerHeight) - 1 || (kept && now >= shown);
		shown = now;
	};
	const onResize = () => {
		const keep = kept;
		// Once the page has drawn itself for the new width, which can move the control.
		requestAnimationFrame(() => {
			place()();
			if (keep) {
				menu.scrollIntoView({ block: "nearest" });
			}
			look();
		});
	};
	place()();
	look();
	const unwatch = [menu, document.documentElement].map((element) =>
		watchSize(element, place),
	);
	// A Sheet scrolls in itself, and its scroll does not bubble.
	addEventListener("scroll", look, true);
	addEventListener("resize", onResize);
	return () => {
		for (const stop of unwatch) {
			stop();
		}
		removeEventListener("scroll", look, true);
		removeEventListener("resize", onResize);
	};
};

/** One action in a Menu. */
export const MenuItem = (
	props: JSX.ButtonHTMLAttributes<HTMLButtonElement>,
) => (
	<button
		type="button"
		role="menuitem"
		tabindex={-1}
		class="ui-menu-item"
		{...props}
	/>
);

export interface MenuItemRadioProps
	extends Omit<JSX.ButtonHTMLAttributes<HTMLButtonElement>, "onSelect"> {
	checked: boolean;
	onSelect: () => void;
}

/** One choice in a Menu, marked with a check when it is the current one. */
export const MenuItemRadio = (props: MenuItemRadioProps) => {
	const [local, rest] = splitProps(props, [
		"checked",
		"onSelect",
		"class",
		"children",
	]);
	return (
		<button
			type="button"
			role="menuitemradio"
			aria-checked={local.checked}
			tabindex={-1}
			class={
				local.class === undefined
					? "ui-menu-item"
					: `ui-menu-item ${local.class}`
			}
			onClick={() => local.onSelect()}
			{...rest}
		>
			<Icon name="check" class="ui-menu-check" />
			<TruncateChild>{local.children}</TruncateChild>
		</button>
	);
};
