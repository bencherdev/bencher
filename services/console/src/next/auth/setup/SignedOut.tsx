import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import Heading from "@bencherdev/ui/Heading";
import { Show, onMount } from "solid-js";
import { signInPath } from "../../../components/auth/authorize/path";
import type { JsonOAuthAuthorization } from "../../../types/bencher";
import { repositoryName } from "./choice";
import { createPress } from "./focus";
import { Can, Device } from "./rows";

/** What the CLI proposes, to a person who has yet to sign in to choose. */
const SignedOut = (props: {
	uuid: string;
	authorization: JsonOAuthAuthorization | undefined;
	/** Whether the page took the session away, and not the person. */
	focus: boolean;
	failure: string | undefined;
	busy: boolean;
	onDeny: () => void;
}) => {
	let heading: HTMLHeadingElement | undefined;
	onMount(() => {
		if (props.focus) {
			heading?.focus();
		}
	});
	const press = createPress(() => props.busy);
	const proposal = () => props.authorization?.setup?.proposal;
	// With its host, and nothing of who can see it: the proposal is the caller's
	// word, and only the server knows its GitHub and what is public there.
	const repository = () => {
		const proposed = proposal()?.repositories[0]?.repository;
		return proposed && repositoryName({ repository: proposed, github: false });
	};
	return (
		<>
			<Heading level={1} size="xl">
				Set up Bencher
			</Heading>
			<dl>
				<Device name={props.authorization?.device} />
				<Show when={repository()}>
					{(repository) => (
						<div class="kv">
							<dt>repository</dt>
							<dd class="mono">{repository()}</dd>
						</div>
					)}
				</Show>
				<Show when={proposal()}>
					{(proposal) => (
						<div class="kv">
							<dt>project</dt>
							<dd>{proposal().project ?? proposal().name}</dd>
						</div>
					)}
				</Show>
				<Can />
			</dl>
			<Show when={props.failure}>
				{(failure) => (
					<Banner status="error" role="alert">
						{failure()}
					</Banner>
				)}
			</Show>
			<Heading level={2} size="lg" tabIndex={-1} ref={heading}>
				Sign in to approve
			</Heading>
			<div class="au-row">
				<ButtonLink
					variant="primary"
					size="lg"
					href={signInPath("/auth/login", props.uuid)}
				>
					Sign in
				</ButtonLink>
				<ButtonLink size="lg" href={signInPath("/auth/signup", props.uuid)}>
					Sign up
				</ButtonLink>
			</div>
			<Button
				size="lg"
				full
				disabled={props.busy}
				onClick={(event) => press(event, props.onDeny)}
			>
				Deny
			</Button>
		</>
	);
};

export default SignedOut;
