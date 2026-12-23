import { render } from "solid-js/web";
import { expect, vi } from "vitest";
import { page } from "vitest/browser";
import { DESKTOP, PHONE, axeInBothThemes } from "../axe/scan";
import PublicBar, { type PublicBarProps } from "./PublicBar";

/**
 * Scan the public bar with axe under the sheet the test imported, with what
 * `open` opens: a page's own sheet draws its menu and its dialog too.
 */
const scan = async (
	props: PublicBarProps,
	signedIn: boolean,
	widths: number[],
	open: () => Promise<void>,
) => {
	vi.stubEnv("PUBLIC_SENTRY_DSN", "https://key@sentry.example/1");
	const html = document.documentElement;
	try {
		await axeInBothThemes(async () => {
			html.toggleAttribute("data-reader", signedIn);
			const root = document.createElement("div");
			root.id = "public-bar";
			root.className = "console";
			document.body.append(root);
			const dispose = render(() => <PublicBar {...props} />, root);
			await open();
			return () => {
				dispose();
				document.body.replaceChildren();
			};
		}, widths);
	} finally {
		vi.unstubAllEnvs();
		html.removeAttribute("data-reader");
	}
};

/** The phone's menu, open. It folds at 767 px, which both themes are scanned at. */
export const scanMenu = (props: PublicBarProps) =>
	scan(props, false, [767, PHONE], async () => {
		await page.getByRole("button", { name: "Menu" }).click();
		await expect
			.element(page.getByRole("link", { name: "Explore" }))
			.toBeVisible();
	});

/** The Feedback dialog of a signed in reader, open. */
export const scanFeedback = (props: PublicBarProps) =>
	scan(props, true, [DESKTOP, PHONE], async () => {
		await page.getByRole("button", { name: "Feedback", exact: true }).click();
		await expect
			.element(page.getByRole("dialog", { name: "Send feedback" }))
			.toBeVisible();
	});
