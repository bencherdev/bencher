import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import Heading from "@bencherdev/ui/Heading";
import { Match, Show, Switch, createSignal } from "solid-js";
import { type Answer, ask } from "./request";

/** Where Open Profile goes: the reader's own Profile, where the digest is set. */
export const PROFILE = "/console/users/settings";

/** A token is a JWT: three base64url parts. */
const TOKEN = /^[\w-]+\.[\w-]+\.[\w-]+$/;

export interface UnsubscribeEffects {
	unsubscribe: (token: string) => Promise<Answer<null>>;
}

export const unsubscribeEffects = (): UnsubscribeEffects => ({
	unsubscribe: (token) =>
		ask("POST", `/v0/auth/unsubscribe?token=${encodeURIComponent(token)}`),
});

type State =
	| { kind: "ready"; busy: boolean; failed: boolean }
	| { kind: "done" }
	| { kind: "invalid" };

/**
 * The alert digest's unsubscribe link: one press turns the digest off, or the
 * link is not valid. Nothing changes before the press.
 */
const Unsubscribe = (props: {
	token: string | undefined;
	effects: UnsubscribeEffects;
}) => {
	const token = props.token && TOKEN.test(props.token) ? props.token : "";
	const [state, setState] = createSignal<State>(
		token ? { kind: "ready", busy: false, failed: false } : { kind: "invalid" },
	);
	const ready = () => {
		const now = state();
		return now.kind === "ready" ? now : undefined;
	};

	const unsubscribe = async () => {
		setState({ kind: "ready", busy: true, failed: false });
		const answer = await props.effects.unsubscribe(token);
		if (answer.ok) {
			setState({ kind: "done" });
		} else if (answer.refused.code === "invalid_unsubscribe") {
			setState({ kind: "invalid" });
		} else {
			setState({ kind: "ready", busy: false, failed: true });
		}
	};

	return (
		<>
			<Heading level={1} size="xl">
				Alert digest
			</Heading>
			<Switch>
				<Match when={ready()}>
					{(now) => (
						<>
							<Show when={now().failed}>
								<Banner status="error" role="alert">
									Not unsubscribed
								</Banner>
							</Show>
							<Button
								variant="primary"
								size="lg"
								full
								disabled={now().busy}
								onClick={unsubscribe}
							>
								Unsubscribe
							</Button>
						</>
					)}
				</Match>
				<Match when={state().kind === "done"}>
					<Banner role="status">Unsubscribed</Banner>
					<ButtonLink size="lg" full href={PROFILE}>
						Open Profile
					</ButtonLink>
				</Match>
				<Match when={state().kind === "invalid"}>
					<Banner status="error" role="alert">
						This link is not valid
					</Banner>
					<ButtonLink size="lg" full href={PROFILE}>
						Open Profile
					</ButtonLink>
				</Match>
			</Switch>
		</>
	);
};

export default Unsubscribe;
