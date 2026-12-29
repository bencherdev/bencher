import Button, { type ButtonProps } from "@bencherdev/ui/Button";
import { createSignal } from "solid-js";

/** Copies `text`, and says so until it is another text. */
const Copy = (
	props: {
		text: string;
		what: string;
		/** What shows the text, which is selected where the browser does not copy it. */
		shown: () => HTMLElement | undefined;
	} & Pick<ButtonProps, "variant" | "size">,
) => {
	const [copied, setCopied] = createSignal<string>();
	const isCopied = () => copied() === props.text;
	const copy = async () => {
		const { text } = props;
		try {
			// A page over plain HTTP has no clipboard, which throws here too.
			await navigator.clipboard.writeText(text);
			setCopied(text);
		} catch {
			setCopied(undefined);
			const shown = props.shown();
			if (shown) {
				getSelection()?.selectAllChildren(shown);
			}
		}
	};
	return (
		<Button
			variant={props.variant ?? "secondary"}
			size={props.size ?? "md"}
			aria-label={`${isCopied() ? "Copied" : "Copy"} ${props.what}`}
			onClick={() => void copy()}
		>
			{isCopied() ? "Copied" : "Copy"}
		</Button>
	);
};

export default Copy;
