import { For } from "solid-js";
import Copy from "./Copy";

/** Commands, a prompt, or a file to copy. */
const Block = (props: {
	/** Its place among the blocks of the tab. */
	number?: number;
	title: string;
	text: string;
	/** Whether the title is the path of the file that the text is. */
	isFile?: boolean | undefined;
	/** Whether to copy it is the page's one primary action. */
	primary?: boolean;
}) => {
	let shown: HTMLPreElement | undefined;
	return (
		<div class="su-block">
			<div class="su-block-head">
				<span>
					{props.number === undefined ? "" : `${props.number} · `}
					{props.isFile ? <Path path={props.title} /> : props.title}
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
				// A file keeps its lines, so the block scrolls, which a keyboard needs the focus for.
				data-file={props.isFile ? "" : undefined}
				tabindex={props.isFile ? 0 : undefined}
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

/** A path, which breaks after a slash. */
const Path = (props: { path: string }) => (
	<span class="mono">
		<For each={props.path.split(/(?<=\/)/)}>
			{(part) => (
				<>
					{part}
					<wbr />
				</>
			)}
		</For>
	</span>
);
