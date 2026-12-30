// The menus of a docs page's actions: popovers, each placed by its control.
const GAP = 6;
const EDGE = 8;

const onScreen = (at: number, size: number, screen: number) =>
	Math.max(EDGE, Math.min(at, screen - EDGE - size));

/** Under its control, its right edge on the control's, or above it where that is off the screen. */
const place = (menu: HTMLElement, opener: HTMLElement) => {
	const anchor = (
		opener.closest(".dz-split") ?? opener
	).getBoundingClientRect();
	const { offsetWidth: width, offsetHeight: height } = menu;
	const under = anchor.bottom + GAP;
	const top = onScreen(under, height, innerHeight);
	menu.style.left = `${onScreen(anchor.right - width, width, document.documentElement.clientWidth)}px`;
	menu.style.top = `${top < under ? onScreen(anchor.top - GAP - height, height, innerHeight) : top}px`;
};

/** Opens each menu by its control, wholly on the screen, and moves the focus through its items. */
export const menus = () => {
	for (const menu of document.querySelectorAll<HTMLElement>(
		".dz-menu[popover]",
	)) {
		const opener = document.querySelector<HTMLElement>(
			`[popovertarget="${menu.id}"]`,
		);
		opener?.setAttribute("aria-expanded", "false");
		const again = () => {
			if (opener && menu.matches(":popover-open")) {
				place(menu, opener);
			}
		};
		addEventListener("resize", again);
		// A scroll bar that comes or goes changes the page's width, and sends no
		// resize. A new height leaves the menu alone, whose control may be scrolled away.
		const { documentElement: html } = document;
		let width = html.clientWidth;
		new ResizeObserver(() => {
			if (html.clientWidth !== width) {
				width = html.clientWidth;
				again();
			}
		}).observe(html);
		menu.addEventListener("toggle", (event) => {
			const open = (event as ToggleEvent).newState === "open";
			opener?.setAttribute("aria-expanded", String(open));
			if (!(open && opener)) {
				return;
			}
			place(menu, opener);
			menu
				.querySelector<HTMLElement>(
					'.ui-menu-item[aria-checked="true"], .ui-menu-item',
				)
				?.focus();
		});
		menu.addEventListener("keydown", (event) => {
			const items = [...menu.querySelectorAll<HTMLElement>(".ui-menu-item")];
			const at = items.indexOf(document.activeElement as HTMLElement);
			const next = {
				ArrowDown: at + 1,
				ArrowUp: at - 1,
				Home: 0,
				End: items.length - 1,
			}[event.key];
			if (next !== undefined && items.length > 0) {
				event.preventDefault();
				items[(next + items.length) % items.length]?.focus();
			}
		});
	}
};
