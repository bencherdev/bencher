import Button, { type ButtonProps } from "@bencherdev/ui/Button";
import { createSignal } from "solid-js";

/** Copies `text`, and says so until it is another text. */
const CopyButton = (props: {
	text: string;
	copy: (text: string) => Promise<void>;
	variant?: ButtonProps["variant"];
}) => {
	const [copied, setCopied] = createSignal<string>();
	const isCopied = () => copied() === props.text;
	return (
		<Button
			variant={props.variant ?? "primary"}
			aria-label={`${isCopied() ? "Copied" : "Copy"} the command`}
			onClick={() => {
				const { text } = props;
				props.copy(text).then(
					() => setCopied(text),
					() => setCopied(undefined),
				);
			}}
		>
			{isCopied() ? "Copied" : "Copy"}
		</Button>
	);
};

export default CopyButton;
