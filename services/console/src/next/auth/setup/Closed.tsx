import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import Heading from "@bencherdev/ui/Heading";
import { Show, onMount } from "solid-js";
import { signInPath } from "../../../components/auth/authorize/path";
import { initCommand } from "./command";
import CopyButton from "./CopyButton";
import { createPress } from "./focus";
import Unrecorded from "./Unrecorded";

/** How a request is over for this reader. `answered` is one that another person approved. */
export type End = "approved" | "redeemed" | "denied" | "ended" | "answered";

const WORDS: Record<End, string> = {
	approved: "Request approved",
	redeemed: "Request approved",
	denied: "Request denied",
	ended: "Request ended",
	answered: "Request answered",
};

/** A request with nothing left to choose here, or one that did not load. */
const Closed = (props: {
	uuid: string;
	end?: End;
	/** Why the page did not load. */
	failure?: string;
	/** Whether this takes the place of what the person was reading. */
	focus: boolean;
	/** The organization of a plan that the person paid for, and its name if it loaded. */
	paid?: { organization: string | undefined } | undefined;
	unpaid?: string | undefined;
	host: string | undefined;
	isSignedIn: boolean;
	busy: boolean;
	copy: (text: string) => Promise<void>;
	/** The setup page. */
	continueTo: string;
	onSignOut: () => void;
	onAgain: () => void;
}) => {
	let heading: HTMLHeadingElement | undefined;
	let again: HTMLButtonElement | undefined;
	const press = createPress(() => props.busy);
	const pressOn = (event: MouseEvent, work: () => void) =>
		press(event, work, (button) => [button, again, heading]);
	onMount(() => {
		if (props.focus) {
			heading?.focus();
		}
	});
	const command = () => initCommand({ host: props.host });
	return (
		<>
			<Heading level={1} size="xl" tabIndex={-1} ref={heading}>
				Set up Bencher
			</Heading>
			<Show when={props.failure}>
				{(failure) => (
					<>
						<Banner status="error" role="alert">
							{failure()}
						</Banner>
						<Button
							variant="primary"
							size="lg"
							full
							disabled={props.busy}
							onClick={(event) => pressOn(event, props.onAgain)}
						>
							Try again
						</Button>
					</>
				)}
			</Show>
			<Show when={props.end}>
				{(end) => (
					<Banner status="warning" role="alert">
						{WORDS[end()]}
					</Banner>
				)}
			</Show>
			<Unrecorded
				failure={props.unpaid}
				busy={props.busy}
				ref={(button) => {
					again = button;
				}}
				onAgain={(event) => pressOn(event, props.onAgain)}
			/>
			<Show when={props.paid}>
				{(paid) => (
					<dl>
						<Show when={paid().organization}>
							{(organization) => (
								<div class="kv">
									<dt>organization</dt>
									<dd>{organization()}</dd>
								</div>
							)}
						</Show>
						<div class="kv">
							<dt>plan</dt>
							<dd>Pro</dd>
						</div>
					</dl>
				)}
			</Show>
			<Show when={props.end === "ended" || props.paid !== undefined}>
				<div class="su-block">
					<div class="su-block-head">
						<span>Terminal</span>
						<CopyButton text={command()} copy={props.copy} />
					</div>
					<pre>{command()}</pre>
				</div>
			</Show>
			<Show when={props.end === "redeemed"}>
				<ButtonLink variant="primary" size="lg" full href={props.continueTo}>
					Continue
				</ButtonLink>
			</Show>
			<Show when={!props.isSignedIn}>
				<ButtonLink
					variant={
						props.end === "ended" || props.failure !== undefined
							? "secondary"
							: "primary"
					}
					size="lg"
					full
					href={signInPath("/auth/login", props.uuid)}
				>
					Sign in
				</ButtonLink>
			</Show>
			<Show
				when={
					props.isSignedIn &&
					(props.end === "answered" || props.failure !== undefined)
				}
			>
				<div>
					<button
						type="button"
						class="lnk"
						disabled={props.busy}
						onClick={(event) => pressOn(event, props.onSignOut)}
					>
						Use a different account
					</button>
				</div>
			</Show>
		</>
	);
};

export default Closed;
