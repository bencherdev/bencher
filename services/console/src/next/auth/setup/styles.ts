import setup from "./setup.css?inline";

let adopted = false;

/**
 * The setup's styles, which only a request of `bencher init` brings: any other
 * consent page loads none of them.
 */
export const adoptStyles = () => {
	if (!adopted) {
		const sheet = new CSSStyleSheet();
		sheet.replaceSync(setup);
		document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
		adopted = true;
	}
};
