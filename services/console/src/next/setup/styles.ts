import css from "./setup.css?inline";

let adopted = false;

/** The setup page's styles, as text that only this page draws, so no other page's stylesheet grows. */
export const adoptStyles = () => {
	if (!adopted) {
		const sheet = new CSSStyleSheet();
		sheet.replaceSync(css);
		document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
		adopted = true;
	}
};
