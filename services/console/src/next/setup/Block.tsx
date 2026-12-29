import Copy from "./Copy";

/** Commands, or a prompt, to copy. */
const Block = (props: {
	/** Its place among the blocks of the tab. */
	number?: number;
	title: string;
	text: string;
	/** Whether to copy it is the page's one primary action. */
	primary?: boolean;
}) => {
	let shown: HTMLPreElement | undefined;
	return (
		<div class="su-block">
			<div class="su-block-head">
				<span>
					{props.number === undefined
						? props.title
						: `${props.number} · ${props.title}`}
				</span>
				<Copy
					text={props.text}
					what={props.title}
					shown={() => shown}
					variant={props.primary ? "primary" : "secondary"}
					size={props.primary ? "md" : "sm"}
				/>
			</div>
			<pre
				ref={(element) => {
					shown = element;
				}}
			>
				{props.text}
			</pre>
		</div>
	);
};

export default Block;
