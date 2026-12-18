// A docs page's behavior: the page row's sheets, the table of contents that
// follows the reading, and the sidebar that opens at the page on screen.
import { currentHeading } from "./reading";

/** The sheets the page row opens: the sidebar and the table of contents. */
const sheets = () => {
	for (const button of document.querySelectorAll<HTMLButtonElement>(
		"[data-sheet]",
	)) {
		const sheet = document.getElementById(button.dataset.sheet ?? "");
		if (!(sheet instanceof HTMLDialogElement)) {
			continue;
		}
		button.setAttribute("aria-expanded", "false");
		button.addEventListener("click", () => {
			sheet.showModal();
			button.setAttribute("aria-expanded", "true");
		});
		sheet.addEventListener("close", () =>
			button.setAttribute("aria-expanded", "false"),
		);
		sheet.addEventListener("click", (event) => {
			const target = event.target as Element;
			// The dimmed page around it, its Done, or a link that moves within the page.
			if (
				target === sheet ||
				target.closest("[data-close]") ||
				target.closest('a[href^="#"]')
			) {
				sheet.close();
			}
		});
	}
};

/** Marks the table of contents' entry for the section on screen. */
const followReading = () => {
	const links = [
		...document.querySelectorAll<HTMLAnchorElement>('.dz-toc a[href^="#"]'),
	];
	const ids = [
		...new Set(links.map((link) => decodeURIComponent(link.hash.slice(1)))),
	];
	const headings = ids.flatMap((id) => {
		const heading = document.getElementById(id);
		return heading ? [heading] : [];
	});
	if (headings.length === 0) {
		return;
	}
	let marked: string | undefined;
	let queued = false;
	const mark = () => {
		queued = false;
		const index = currentHeading(
			headings.map((heading) => heading.getBoundingClientRect().top),
			window.innerHeight,
		);
		const id = index === undefined ? undefined : headings[index]?.id;
		if (id === marked) {
			return;
		}
		marked = id;
		for (const link of links) {
			if (decodeURIComponent(link.hash.slice(1)) === id) {
				link.setAttribute("aria-current", "true");
			} else {
				link.removeAttribute("aria-current");
			}
		}
		const side = document.querySelector(".dz-side");
		const shown = side?.querySelector<HTMLElement>('[aria-current="true"]');
		if (side && shown) {
			const top = shown.offsetTop - side.clientHeight / 2;
			side.scrollTop = Math.max(0, top);
		}
	};
	const queue = () => {
		if (!queued) {
			queued = true;
			requestAnimationFrame(mark);
		}
	};
	window.addEventListener("scroll", queue, { passive: true });
	window.addEventListener("resize", queue, { passive: true });
	mark();
};

/** Brings the sidebar's current page into its own view, without moving the page. */
const openAtPage = () => {
	const rail = document.querySelector<HTMLElement>(".dz-rail");
	const current = rail?.querySelector<HTMLElement>('[aria-current="page"]');
	if (rail && current && rail.scrollHeight > rail.clientHeight) {
		rail.scrollTop = Math.max(
			0,
			current.offsetTop - rail.clientHeight / 2 + current.offsetHeight / 2,
		);
	}
};

sheets();
followReading();
openAtPage();
