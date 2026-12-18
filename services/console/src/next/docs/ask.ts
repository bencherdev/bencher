/** A chat that a page's actions open with a prompt about the page. */
export interface AskTool {
	name: string;
	/** The chat's new conversation, which takes the prompt as `q`. */
	href: string;
}

/** Each chat Open in reaches, in the menu's order. */
export const ASK_TOOLS: readonly AskTool[] = [
	{ name: "Claude", href: "https://claude.ai/new" },
	{ name: "ChatGPT", href: "https://chatgpt.com/" },
];

/** A chat's new conversation, with the prompt filled in. */
export const askHref = (href: string, prompt: string) => {
	const url = new URL(href);
	url.searchParams.set("q", prompt);
	return url.href;
};
