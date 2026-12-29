interface Props {
	value: undefined | null | string;
	valid: undefined | null | boolean;
	config: InputConfig;
	handleField: (value: string) => void;
}

export interface InputConfig {
	icon: string;
	type: string;
	placeholder: string;
	help: string;
	validate: (value: string) => boolean;
}

const Input = (props: Props) => {
	return (
		<div class="control has-icons-left has-icons-right">
			<span class="icon is-small is-left">
				<i class={props.config.icon} />
			</span>
			<input
				class="input"
				type={props.config.type}
				placeholder={props.config.placeholder}
				value={props.value as string}
				onInput={(event) => props.handleField(event.target.value)}
			/>
			{props.valid && (
				<span class="icon is-small is-right">
					<i class="fas fa-check" />
				</span>
			)}
		</div>
	);
};

export default Input;
