import Button from "@bencherdev/ui/Button";
import TextInput from "@bencherdev/ui/TextInput";
import { Show, createSignal } from "solid-js";
import type { JsonConsoleOrganization } from "../../types/bencher";
import type { Api } from "../api";
import { useQueryResult } from "../query";
import { failureOf } from "./failure";
import { mayInviteQuery, organizationPath } from "./query";

/** The API refuses an address without a name before its `@`. */
const sendable = (email: string) => email.trim().indexOf("@") > 0;

/** Invite a colleague to the organization, for a reader who may. */
const Invite = (props: { api: Api; organization: JsonConsoleOrganization }) => {
	const mayInvite = useQueryResult(() =>
		mayInviteQuery(props.api, props.organization),
	);
	const [email, setEmail] = createSignal("");
	const [sending, setSending] = createSignal(false);
	const [sent, setSent] = createSignal("");
	const [failure, setFailure] = createSignal("");
	let input: HTMLInputElement | undefined;
	const send = async () => {
		const to = email().trim();
		setSending(true);
		setSent("");
		setFailure("");
		try {
			await props.api.send(
				"POST",
				`${organizationPath(props.organization)}/members`,
				{ email: to, role: "leader" },
			);
			setSent(`Invitation sent to ${to}`);
			// The reader can be typing the next address already.
			if (email().trim() === to) {
				setEmail("");
				// Send invite turns itself off once the field is empty.
				input?.focus();
			}
		} catch (error) {
			setFailure(failureOf(error, "Bencher did not send the invitation"));
		} finally {
			setSending(false);
		}
	};
	return (
		<Show when={mayInvite().data}>
			<form
				class="su-invite"
				aria-labelledby="su-invite"
				onSubmit={(event) => {
					event.preventDefault();
					if (sendable(email()) && !sending()) {
						void send();
					}
				}}
			>
				<h2 class="seclabel" id="su-invite">
					Invite to {props.organization.name}
				</h2>
				<div class="toolbar inrow">
					<TextInput
						type="email"
						aria-label="Email"
						placeholder="name@company.com"
						autocomplete="off"
						value={email()}
						onInput={(event) => setEmail(event.currentTarget.value)}
						ref={(element: HTMLInputElement) => {
							input = element;
						}}
					/>
					<Button type="submit" disabled={!sendable(email()) || sending()}>
						Send invite
					</Button>
				</div>
				<span class="su-sent" role="status">
					{sent()}
				</span>
				<Show when={failure()}>
					<p class="ferror" role="alert">
						{failure()}
					</p>
				</Show>
			</form>
		</Show>
	);
};

export default Invite;
