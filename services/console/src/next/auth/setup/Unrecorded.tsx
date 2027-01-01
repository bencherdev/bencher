import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import { Show } from "solid-js";

/** A payment that Stripe has and Bencher could not record yet, with a way to try again. */
const Unrecorded = (props: {
	failure: string | undefined;
	busy: boolean;
	/** The button, for the focus after its press. */
	ref: (button: HTMLButtonElement) => void;
	onAgain: (event: MouseEvent) => void;
}) => (
	<Show when={props.failure}>
		{(failure) => (
			<Banner status="error" role="alert" class="load-error">
				<span class="grow">{failure()}</span>
				<Button
					size="sm"
					ref={props.ref}
					disabled={props.busy}
					onClick={(event) => props.onAgain(event)}
				>
					Try again
				</Button>
			</Banner>
		)}
	</Show>
);

export default Unrecorded;
