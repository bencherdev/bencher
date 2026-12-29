import Icon from "@bencherdev/ui/Icon";
import Copy from "./Copy";

/** A key's secret, which nothing keeps once the page is gone. */
const KeyBox = (props: {
	number: number;
	value: string;
	/** Whether to copy it is the page's one primary action. */
	primary?: boolean;
}) => {
	let shown: HTMLSpanElement | undefined;
	return (
		<div class="su-keybox">
			<div class="su-block-head">
				<span>{props.number} · Key</span>
				<span class="fwarn">
					<Icon name="warning" />
					Shown once
				</span>
			</div>
			<div class="secret" role="status" aria-label="Your new project key">
				<span
					ref={(element) => {
						shown = element;
					}}
				>
					{props.value}
				</span>
				<Copy
					text={props.value}
					what="the key"
					shown={() => shown}
					variant={props.primary ? "primary" : "secondary"}
				/>
			</div>
		</div>
	);
};

export default KeyBox;
