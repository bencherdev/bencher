import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Heading from "@bencherdev/ui/Heading";
import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import type {
	JsonOAuthAuthorization,
	JsonOAuthRedirect,
} from "../../../types/bencher";
import { isWebUrl } from "../../../util/webUrl";
import { pasteable } from "../CliCode";
import { initCommand } from "./command";
import CopyButton from "./CopyButton";
import {
	type Refused,
	type Reply,
	type SetupEffects,
	UNREACHABLE,
	failureText,
} from "./effects";
import { createPress } from "./focus";
import Unrecorded from "./Unrecorded";

const POLL = 2_000;
const SECOND = 1_000;

/**
 * A setup that is approved, whose code has yet to reach the CLI: the setup's
 * steps, and the command with the code. A CLI that says it listens gets a new
 * code from this browser, and the page leaves once the code is used.
 */
const Held = (props: {
	authorization: JsonOAuthAuthorization | undefined;
	repository: string | undefined;
	/** The code that this browser has. The server keeps none, so a page that loads again has none. */
	code: string | undefined;
	/** When that code ends, if the page has read it since. */
	end: string | undefined;
	/** Whether this takes the place of what the person was reading. */
	focus: boolean;
	host: string | undefined;
	/** How far the server's clock is ahead of this browser's. */
	ahead: number;
	/** Why a payment of the person's was not recorded. */
	unpaid: string | undefined;
	effects: Pick<SetupEffects, "code" | "copy">;
	/** Read the request again, into `authorization`. */
	read: () => Promise<Reply<JsonOAuthAuthorization>>;
	/** Use up a promise to listen, unless this browser has: the answer gives it back. */
	claim: (promise: number) => (() => void) | undefined;
	busy: boolean;
	onAgain: () => void;
	onLeave: (to: string) => void;
	onRefused: (refused: Refused) => void;
	/** The request is no longer one that waits for its code. */
	onMoved: () => void;
}) => {
	const [code, setCode] = createSignal(props.code);
	/** When the code that the page shows ends, once the page knows it. */
	const [end, setEnd] = createSignal(props.end);
	/** Whether a code is on its way: a second one would replace it. */
	const [busy, setBusy] = createSignal(false);
	const [failure, setFailure] = createSignal<string>();
	const [now, setNow] = createSignal(Date.now());
	let heading: HTMLHeadingElement | undefined;
	let again: HTMLButtonElement | undefined;
	const press = createPress(() => props.busy);
	let isOpen = true;
	/** How many codes the page has asked for. */
	let asked = 0;
	let timer: ReturnType<typeof setTimeout> | undefined;
	const clock = setInterval(() => setNow(Date.now()), SECOND);
	const stop = () => {
		isOpen = false;
		clearTimeout(timer);
		clearInterval(clock);
	};
	onCleanup(stop);

	const device = () => props.authorization?.device ?? "the CLI";
	/** The seconds that the code has left, once the page knows its end. */
	const left = () => {
		const ends = end();
		return code() === undefined || ends === undefined
			? undefined
			: Math.max(
					0,
					Math.ceil((Date.parse(ends) - now() - props.ahead) / SECOND),
				);
	};
	const isExpired = () => left() === 0;

	/** Ask for a code, or say why none came: here if another try may help, or else at the choices. */
	const make = async () => {
		asked++;
		const reply = await props.effects.code();
		if (!isOpen) {
			return undefined;
		}
		if (reply.ok) {
			return reply.data;
		}
		if (
			reply.status === undefined ||
			reply.status === 429 ||
			reply.status >= 500
		) {
			setFailure(failureText(reply));
			return undefined;
		}
		stop();
		props.onRefused(reply);
		return undefined;
	};

	/** Show the code of `redirect`, with its own end and never the last one's. */
	const keep = async ({ url }: JsonOAuthRedirect) => {
		const reply = await props.read();
		if (!isOpen) {
			return;
		}
		const code = isWebUrl(url)
			? pasteable(new URL(url).searchParams.get("code") ?? undefined)
			: undefined;
		setNow(Date.now());
		setEnd(reply.ok ? reply.data.setup?.code_expiration : undefined);
		setCode(code);
		setFailure(code ? undefined : UNREACHABLE);
	};

	const show = async (event: MouseEvent) => {
		const button = event.currentTarget as HTMLElement;
		setBusy(true);
		setFailure(undefined);
		const redirect = await make();
		if (redirect) {
			await keep(redirect);
		}
		setBusy(false);
		// The button was off meanwhile, which takes the focus, or the code took its place.
		if (isOpen && document.activeElement === document.body) {
			(button.isConnected ? button : heading)?.focus();
		}
	};

	const poll = async () => {
		const before = asked;
		const reply = await props.read();
		if (!isOpen) {
			return;
		}
		const setup = reply.ok ? reply.data.setup : undefined;
		if (reply.ok && (setup?.state as string | undefined) !== "approved") {
			stop();
			props.onMoved();
			return;
		}
		if (!reply.ok && reply.status === 404) {
			stop();
			props.onMoved();
			return;
		}
		if (reply.ok && before === asked) {
			if (end() === undefined) {
				setEnd(setup?.code_expiration);
			} else if (end() !== setup?.code_expiration) {
				// Another tab made a code, and the server takes only the newest one.
				setCode(undefined);
			}
		}
		const promise = setup?.listener?.promise;
		// Claimed before its code is made, so that no other tab makes one that replaces it.
		const release =
			promise === undefined || busy() ? undefined : props.claim(promise);
		if (release) {
			setBusy(true);
			// Never a code that the page has shown: the CLI may have sent that one.
			const redirect = await make();
			if (redirect && !redirect.hold && isWebUrl(redirect.url)) {
				stop();
				props.onLeave(redirect.url);
				return;
			}
			release();
			if (redirect) {
				// The CLI stopped listening meanwhile, so the person takes the code there.
				await keep(redirect);
			}
			setBusy(false);
		}
		if (isOpen) {
			timer = setTimeout(poll, POLL);
		}
	};
	onMount(() => {
		if (props.focus) {
			heading?.focus();
		}
		void poll();
	});

	return (
		<>
			<div class="su-intro">
				<Show when={props.repository}>
					{(repository) => (
						<div class="eyebrow">
							<span class="as-typed">{repository()}</span>
						</div>
					)}
				</Show>
				<Heading level={1} size="xl">
					Set up Bencher
				</Heading>
			</div>
			<Unrecorded
				failure={props.unpaid}
				busy={props.busy}
				ref={(button) => {
					again = button;
				}}
				onAgain={(event) =>
					press(event, props.onAgain, (button) => [button, again, heading])
				}
			/>
			<Show when={failure()}>
				{(failure) => (
					<Banner status="error" role="alert">
						{failure()}
					</Banner>
				)}
			</Show>
			<div class="su-cols">
				<ol class="su-steps">
					<li class="su-step" data-state="ask">
						<span class="su-mark" data-state="ask">
							<span class="su-square" />
							<span class="sr-only">Needs you</span>
						</span>
						<span class="su-name">Approved</span>
						<span class="su-meta">
							<span class="su-data" title={device()}>
								{device()}
							</span>
							<span class="su-state">Waiting for the code</span>
						</span>
					</li>
					<For each={NEXT_STEPS}>
						{(name) => (
							<li class="su-step" data-state="todo">
								<span class="su-mark" data-state="todo" />
								<span class="su-name">{name}</span>
								<span class="su-meta">
									<span class="su-state">Not started</span>
								</span>
							</li>
						)}
					</For>
				</ol>
				<div class="su-now">
					<h2 class="seclabel" tabIndex={-1} ref={heading}>
						Code for {device()}
					</h2>
					<Show
						when={!isExpired() && code()}
						fallback={
							<div class="secret su-code" data-expired="">
								<span>{code() ? "-" : "Hidden"}</span>
								<Show when={!code()}>
									<Button
										variant="primary"
										disabled={busy()}
										onClick={(event) => void show(event)}
									>
										Show code
									</Button>
								</Show>
							</div>
						}
					>
						{(code) => {
							const command = () =>
								initCommand({ host: props.host, code: code() });
							return (
								<div class="secret su-code">
									<span>{command()}</span>
									<CopyButton text={command()} copy={props.effects.copy} />
								</div>
							);
						}}
					</Show>
					<div class="su-line">
						<Show when={code()}>
							<span role={isExpired() ? "status" : "timer"}>
								<Show when={left() !== undefined}>
									<Show when={!isExpired()} fallback="Expired">
										Expires in <b class="mono">{clockOf(left() ?? 0)}</b>
									</Show>
								</Show>
							</span>
							<span class="spacer" />
							<Button
								variant={isExpired() ? "primary" : "secondary"}
								disabled={busy()}
								onClick={(event) => void show(event)}
							>
								New code
							</Button>
						</Show>
					</div>
				</div>
			</div>
		</>
	);
};

export default Held;

const NEXT_STEPS = ["Repository linked", "Baseline", "Pull request", "Checked"];

const clockOf = (seconds: number) =>
	`${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
