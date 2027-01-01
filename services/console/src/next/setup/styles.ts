import css from "./setup.css?inline";

const adopted = new Set<string>();

/** A part's styles, as text that only it draws, so no other page's stylesheet grows. */
export const adopt = (css: string) => {
	if (!adopted.has(css)) {
		const sheet = new CSSStyleSheet();
		sheet.replaceSync(css);
		document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
		adopted.add(css);
	}
};

/** The styles of the setup page. */
export const adoptStyles = () => adopt(css);
