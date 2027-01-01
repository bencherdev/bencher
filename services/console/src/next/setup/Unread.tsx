import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";

/** The newest read of the steps failed. */
const Unread = (props: { onRetry: () => void }) => (
	<Banner status="error" role="alert" class="load-error">
		<span class="grow">The setup did not load</span>
		<Button size="sm" onClick={() => props.onRetry()}>
			Retry
		</Button>
	</Banner>
);

export default Unread;
