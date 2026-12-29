import Input, { type InputConfig } from "./Input";

export type FieldHandler = (key: string, value: string, valid: boolean) => void;

interface Props {
	fieldKey: string;
	label?: undefined | string;
	value: undefined | null | string;
	valid: undefined | null | boolean;
	config: InputConfig;
	handleField: FieldHandler;
}

const Field = (props: Props) => (
	<div class="field">
		{/* biome-ignore lint/a11y/noLabelWithoutControl: bulma form */}
		{props.label && <label class="label is-medium">{props.label}</label>}
		<Input
			value={props.value}
			valid={props.valid}
			config={props.config}
			handleField={(value) =>
				props.handleField(props.fieldKey, value, props.config.validate(value))
			}
		/>
		{props.valid === false && <p class="help is-danger">{props.config.help}</p>}
	</div>
);

export default Field;
