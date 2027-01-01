import Button from "@bencherdev/ui/Button";
import Dialog from "@bencherdev/ui/Dialog";
import Icon from "@bencherdev/ui/Icon";
import { For, Show } from "solid-js";

/** What a repository loses. */
export interface Ending {
	label: string;
	name: string;
	end: string;
}

/** A change that ends something, which the reader confirms first. */
export interface Asked {
	title: string;
	/** The confirming button's label. */
	action: string;
	ends?: Ending[];
	act: () => void;
}

const Confirm = (props: { asked: Asked; onDismiss: () => void }) => (
	<Dialog
		role="alertdialog"
		aria-labelledby="gh-title"
		onDismiss={props.onDismiss}
	>
		<div class="ui-dialog-head">
			<h2 id="gh-title">{props.asked.title}</h2>
			<Button
				variant="ghost"
				iconOnly
				aria-label="Close"
				onClick={props.onDismiss}
			>
				<Icon name="close" />
			</Button>
		</div>
		<Show when={props.asked.ends?.length}>
			<div class="ui-dialog-body">
				<dl>
					<For each={props.asked.ends}>
						{({ label, name, end }) => (
							<div class="kv">
								<dt>{label}</dt>
								<dd>
									<span class="mono">{name}</span> {end}
								</dd>
							</div>
						)}
					</For>
				</dl>
			</div>
		</Show>
		<div class="ui-dialog-foot">
			<Button onClick={props.onDismiss}>Cancel</Button>
			<Button
				variant="destructive"
				onClick={() => {
					props.onDismiss();
					props.asked.act();
				}}
			>
				{props.asked.action}
			</Button>
		</div>
	</Dialog>
);

export default Confirm;
