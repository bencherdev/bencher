import Heading from "@bencherdev/ui/Heading";
import { Match, Switch, createSignal, onCleanup, onMount } from "solid-js";
import type {
	JsonOAuthAuthorization,
	JsonOAuthDecision,
	JsonOAuthRedirect,
	JsonSession,
	JsonSetupOptions,
} from "../../../types/bencher";
import { isWebUrl } from "../../../util/webUrl";
import { pasteable } from "../CliCode";
import Choices from "./Choices";
import {
	type Approved,
	DELETED,
	EVERY_STEP,
	NO_ACCESS,
	type Refusal,
	type Selection,
	isSelected,
	keptSelection,
	madeBefore,
	refusalOf,
	refusedSelection,
	repositoryName,
	selectionOf,
	stepsAfter,
} from "./choice";
import Closed, { type End } from "./Closed";
import {
	type Refused,
	type Reply,
	type SetupEffects,
	UNREACHABLE,
	failureText,
} from "./effects";
import Held from "./Held";
import { claimPromise } from "./promise";
import SignedOut from "./SignedOut";
import { adoptStyles } from "./styles";

/** What the page shows. */
type Stage =
	| { kind: "loading"; words: string }
	| {
			kind: "choices";
			options: JsonSetupOptions;
			selection: Selection;
			refused?: Refusal | undefined;
			/** Whether this takes the place of what the person was reading. */
			focus: boolean;
	  }
	| { kind: "failed"; text: string }
	| { kind: "signed out"; focus: boolean }
	| {
			kind: "held";
			code: string | undefined;
			/** When the code ends, if the page has read it since. */
			end: string | undefined;
			focus: boolean;
	  }
	| {
			kind: "closed";
			end: End;
			focus: boolean;
			/** The organization of a plan that the person paid for here, by its name if it loaded. */
			paid?: { organization: string | undefined } | undefined;
	  }
	| { kind: "leaving"; words: string };

const LOADING: Stage = { kind: "loading", words: "Loading" };
const RECORDING: Stage = { kind: "loading", words: "Recording the payment" };
const RETURNING = "Returning you to this computer";
/** The setup's own page. */
const SETUP_PATH = "/console/setup";
/** The page of any other request to connect. */
const CONSENT_PATH = "/auth/authorize";

/** More payments than a person makes at once: each was read from Stripe to be here. */
const PAYMENTS = 8;

/**
 * The page of a setup that the Bencher CLI proposes, in every state of it: what
 * to choose, the checkout that a plan needs, the code for a CLI that does not
 * listen, and how the request ended.
 */
const Setup = (props: {
	uuid: string;
	effects: SetupEffects;
	/** What the page that holds this has read already. */
	first?: [JsonOAuthAuthorization, JsonSession | undefined];
	/** The code that the page's address carried. */
	code?: string | undefined;
	/** The API's URL, unless it is Bencher Cloud's. */
	host?: string | undefined;
}) => {
	const [authorization, setAuthorization] =
		createSignal<JsonOAuthAuthorization>();
	const [session, setSession] = createSignal<JsonSession>();
	const [stage, setStage] = createSignal<Stage>(LOADING);
	/** Why a payment was not recorded, or why nobody knows of one, which stands beside whatever the page shows. */
	const [unpaid, setUnpaid] = createSignal<string>();
	const [busy, setBusy] = createSignal(false);
	/** The server's clock, which counts down to the end of a code. */
	const [ahead, setAhead] = createSignal<number>();
	/** The name of the repository that was approved. */
	const [repository, setRepository] = createSignal<string>();
	/** The steps after its approval. */
	const [steps, setSteps] = createSignal(EVERY_STEP);
	/** Why a Deny did not go through, for a page that shows no choices. */
	const [denial, setDenial] = createSignal<string>();
	adoptStyles();

	/** The stage, if it is of this kind. */
	const at = <Kind extends Stage["kind"]>(kind: Kind) => {
		const now = stage();
		return now.kind === kind
			? (now as Extract<Stage, { kind: Kind }>)
			: undefined;
	};

	const next = (path: string) => `${path}?request=${props.uuid}`;
	/** To the CLI, its code page, or Stripe, where Back comes back here. */
	const leave = (words: string, to: string) => {
		setStage({ kind: "leaving", words });
		props.effects.leave(to);
	};
	/** To the setup page, which Back would only bring the person to again. */
	const goOn = () => {
		setStage({ kind: "leaving", words: "Opening the setup" });
		props.effects.replace(next(SETUP_PATH));
	};
	const close = (
		end: End,
		focus = true,
		paid?: { organization: string | undefined },
	) => setStage({ kind: "closed", end, focus, paid });
	/** What the request is to nobody in particular, with a way to sign in. */
	const signOut = (focus = true) => {
		setSession(undefined);
		setUnpaid(undefined);
		const state = authorization()?.setup?.state as string | undefined;
		if (state === undefined) {
			// Nobody knows the request yet, so the page still says why.
			setStage((stage) =>
				stage.kind === "failed" ? stage : { kind: "failed", text: UNREACHABLE },
			);
		} else if (state === "pending" || state === "checkout") {
			setStage({ kind: "signed out", focus });
		} else {
			close(state as End, focus);
		}
	};
	const hold = (
		code: string | undefined,
		view: Reply<JsonOAuthAuthorization>,
		focus: boolean,
	) => {
		const end = view.ok ? view.data.setup?.code_expiration : undefined;
		setStage({ kind: "held", code, end, focus });
	};
	const choose = (
		options: JsonSetupOptions,
		selection: Selection,
		refused?: Refusal,
		focus = false,
	) => setStage({ kind: "choices", options, selection, refused, focus });
	const nameRepository = (
		{ repositories }: JsonSetupOptions,
		chosen: string | undefined,
	) => {
		const listed = repositories.find(({ repository }) => repository === chosen);
		setRepository(listed && repositoryName(listed));
	};

	const read = async () => {
		const reply = await props.effects.view();
		if (reply.ok) {
			setAuthorization(reply.data);
			const { at } = reply;
			// An answer's time is a whole second, rounded down, and it took a while to
			// come, so the one that is furthest ahead is the closest.
			setAhead((ahead) =>
				Math.max(ahead ?? Number.NEGATIVE_INFINITY, at - Date.now()),
			);
		}
		return reply;
	};

	/** The options, once each payment that waits is recorded. */
	const record = async (): Promise<Reply<JsonSetupOptions>> => {
		const waits = unpaid() !== undefined;
		setUnpaid(undefined);
		let reply = await props.effects.options();
		for (let payment = 0; payment < PAYMENTS && reply.ok; payment++) {
			const { checkout } = reply.data;
			if (!checkout?.paid || checkout.recorded) {
				break;
			}
			setStage((stage) => (stage.kind === "loading" ? RECORDING : stage));
			const failure = await props.effects.record(checkout);
			if (failure !== undefined) {
				setUnpaid(failure);
				break;
			}
			reply = await props.effects.options();
		}
		// A session that ended is told by its own page, but for a payment that waits.
		if (!reply.ok && reply.status !== 404 && (waits || reply.status !== 401)) {
			// A payment can be there that nobody knows of yet, so there is a way to try again.
			setUnpaid(failureText(reply));
		}
		return reply;
	};
	/** The same at a load, for the choice that the server has. */
	const readOptions = async () => {
		const reply = await record();
		if (reply.ok) {
			nameRepository(reply.data, reply.data.selected.repository);
			setSteps(stepsAfter(reply.data));
		}
		return reply;
	};

	/** The code in the address, for the first load alone: any later one can be past it. */
	let given = pasteable(props.code);

	/** Say why the page did not load, beside the choices if the person has them and can still make one. */
	const fail = (reply: Refused, isOver = false) => {
		if (at("choices") && !isOver) {
			setUnpaid(failureText(reply));
		} else {
			setUnpaid(undefined);
			setStage({ kind: "failed", text: failureText(reply) });
		}
	};

	/**
	 * Read the request, the session, and the options, and show the state that they
	 * say. What the person has chosen meanwhile stays chosen.
	 */
	const load = async (
		first?: [JsonOAuthAuthorization, JsonSession | undefined],
		focus = false,
	) => {
		const code = given;
		given = undefined;
		const [view, reader] = first
			? ([{ ok: true, data: first[0], at: 0 }, { session: first[1] }] as const)
			: await Promise.all([
					read(),
					props.effects.session().then(
						(session) => ({ session }),
						() => undefined,
					),
				]);
		const session = reader?.session;
		if (reader) {
			setSession(session);
		}
		if (!view.ok) {
			if (view.status === 404) {
				close("ended", focus);
			} else if (code) {
				hold(code, view, focus);
			} else {
				fail(view);
			}
			return;
		}
		setAuthorization(view.data);
		if (view.data.setup === undefined) {
			setStage({ kind: "leaving", words: "Opening the request" });
			props.effects.replace(next(CONSENT_PATH));
			return;
		}
		const state: string = view.data.setup.state;
		if (state === "approved" && code) {
			// The code in the address is this browser's own, with or without its session.
			if (session) {
				await readOptions();
			} else if (!reader) {
				setUnpaid(UNREACHABLE);
			}
			hold(code, view, focus);
			return;
		}
		if (!reader) {
			// Nobody said that the session ended, so nobody is asked to sign in.
			fail({ ok: false }, state !== "pending" && state !== "checkout");
			return;
		}
		if (!session) {
			if (state === "redeemed") {
				goOn();
			} else {
				signOut(focus);
			}
			return;
		}
		await arrive(state, await readOptions(), focus);
	};

	const arrive = async (
		state: string | undefined,
		options: Reply<JsonSetupOptions>,
		focus: boolean,
	) => {
		if (!options.ok && options.status === 401) {
			return signOut();
		}
		const found = options.ok ? options.data : undefined;
		const checkout = found?.checkout;
		switch (state) {
			case "redeemed":
				return unpaid() === undefined ? goOn() : close("redeemed", focus);
			case "denied":
			case "ended": {
				if (!(checkout?.recorded && checkout.paid)) {
					return close(state, focus);
				}
				const named = await props.effects.organization(checkout.organization);
				return close(state, focus, {
					organization: named.ok ? named.data.name : undefined,
				});
			}
			case "approved":
				// Only the person who approved it can read the options.
				return !options.ok && options.status === 404
					? close("answered", focus)
					: hold(undefined, { ok: false }, focus);
		}
		if (!options.ok) {
			return options.status === 404 ? close("answered", focus) : fail(options);
		}
		const seen = at("choices");
		const selection = seen
			? keptSelection(options.data, seen.selection)
			: selectionOf(options.data);
		const isPaid =
			state === "checkout" && checkout?.paid && unpaid() === undefined;
		if (isPaid && isSelected(options.data, selection)) {
			const reply = await props.effects.code();
			return reply.ok ? follow(reply.data, focus) : refuse(reply);
		}
		if (!seen) {
			return choose(options.data, selection, refusalOf(options.data), focus);
		}
		// Only what is said of the project holds once a payment is recorded.
		const { refused } = seen;
		const stays = unpaid() !== undefined || refused?.row === "project";
		return choose(options.data, selection, stays ? refused : undefined);
	};

	/** Go where the API's answer to an approval leads: to the CLI, its code page, or Stripe. */
	const follow = async (redirect: JsonOAuthRedirect, focus = true) => {
		const { url: to, hold: isHeld, promise } = redirect;
		const url = isWebUrl(to) ? new URL(to) : undefined;
		const named = url?.searchParams.get("code") ?? undefined;
		// Only a checkout has no code, and it needs no CLI.
		if (url && named === undefined && !isHeld && promise === undefined) {
			return leave("Opening the checkout", to);
		}
		const code = pasteable(named);
		if (!(url && code)) {
			return setStage((stage) => failing(stage, UNREACHABLE));
		}
		if (take(redirect)) {
			return leave(RETURNING, to);
		}
		if (isHeld || promise !== undefined) {
			// The server says the steps once it has the choice. That can take a while, and the
			// code waits for nothing but its end, for its countdown.
			void props.effects.options().then((options) => {
				if (options.ok) {
					setSteps(stepsAfter(options.data));
				}
			});
			return hold(code, await read(), focus);
		}
		if (url.origin !== location.origin) {
			return leave(RETURNING, to);
		}
		// The code page reads the request, to name its device and to make a new code.
		url.searchParams.set("request", props.uuid);
		leave("Opening the code", url.href);
	};

	/** Use up a promise of the CLI before its code is made, unless this browser has: the answer is how to give it back. */
	const claim = (promise: number) =>
		claimPromise(localStorage, props.uuid, promise);

	/** Whether the answer uses up a promise of the CLI that this browser has not used, which it now has. */
	const take = ({ hold, promise }: JsonOAuthRedirect) =>
		!hold && promise !== undefined && claim(promise) !== undefined;

	/** The choices with why nothing came of a press, on no row. */
	const failing = (stage: Stage, text: string): Stage =>
		stage.kind === "choices"
			? { ...stage, refused: { row: "form", text } }
			: { kind: "failed", text };

	/** Say why a choice, or a code for it, was refused: on its row if it has one. */
	const refuse = async (
		reply: Refused,
		approved?: Approved,
	): Promise<unknown> => {
		if (reply.status === 401) {
			return signOut();
		}
		if (reply.status === undefined) {
			return setStage((stage) => failing(stage, failureText(reply)));
		}
		const isUnknown = reply.code === "oauth_request_not_found";
		if (isUnknown || reply.code === "oauth_request_answered") {
			const view = await read();
			const state: string | undefined = view.ok
				? view.data.setup?.state
				: undefined;
			if (state === "denied" || state === "ended" || state === "redeemed") {
				return load(undefined, true);
			}
			if (isUnknown) {
				// The API knows none for a person who is not the one that approved it.
				return view.ok
					? close("answered")
					: view.status === 404
						? close("ended")
						: setStage((stage) => failing(stage, failureText(view)));
			}
		}
		// What the choice was refused for has changed since the options were read.
		const options = await props.effects.options();
		if (!options.ok) {
			return options.status === 404
				? close("answered")
				: setStage((stage) => failing(stage, failureText(reply)));
		}
		const refusal = refusalFor(reply, options.data);
		return choose(
			options.data,
			refusedSelection(options.data, approved, refusal),
			refusal,
			true,
		);
	};

	const approve = async (approved: Approved) => {
		const { choice } = approved;
		const seen = stage();
		const decision: JsonOAuthDecision = { approve: true, setup: choice };
		let reply = await props.effects.decide(decision);
		if (!reply.ok && reply.code === "fresh_sign_in") {
			if (!(await props.effects.signInAgain())) {
				setStage((stage) => failing(stage, "Sign in again to approve."));
				return;
			}
			reply = await props.effects.decide(decision);
		}
		if (!reply.ok && reply.code === "setup_refused") {
			// A payment came in since the page was read: record it, and press once more.
			const before = await props.effects.options();
			if (
				before.ok &&
				before.data.checkout?.paid &&
				!before.data.checkout.recorded
			) {
				await record();
				if (unpaid() === undefined) {
					reply = await props.effects.decide(decision);
				}
			}
		}
		if (!reply.ok) {
			return refuse(reply, approved);
		}
		if (seen.kind === "choices") {
			nameRepository(seen.options, choice.repository);
			// Those of an earlier choice
			setSteps(EVERY_STEP);
		}
		return follow(reply.data);
	};

	const deny = async () => {
		const reply = await props.effects.decide({ approve: false });
		if (reply.ok) {
			const to = reply.data.url;
			return isWebUrl(to) && take(reply.data)
				? leave(RETURNING, to)
				: close("denied");
		}
		if (reply.status === 404 || reply.status === 409) {
			return load(undefined, true);
		}
		if (stage().kind === "choices") {
			setStage((stage) => failing(stage, failureText(reply)));
		} else {
			setDenial(failureText(reply));
		}
	};

	const press = (work: () => Promise<unknown>) => {
		setBusy(true);
		setDenial(undefined);
		void work().finally(() => setBusy(false));
	};
	const again = () => press(() => load(undefined, true));
	const useAnother = () =>
		press(async () => {
			await props.effects.signOut();
			signOut();
		});

	onMount(() => {
		document.title = "Set up Bencher | Bencher";
		press(() => load(props.first));
	});
	// Back from the CLI's address, a page that the browser kept still says that it is leaving.
	const back = (event: PageTransitionEvent) => {
		if (event.persisted) {
			press(() => load());
		}
	};
	addEventListener("pageshow", back);
	onCleanup(() => removeEventListener("pageshow", back));

	return (
		<Switch>
			<Match when={at("loading")}>
				{(loading) => (
					<>
						<Heading level={1} size="xl">
							Set up Bencher
						</Heading>
						<p class="au-busy" role="status">
							{loading().words}
						</p>
					</>
				)}
			</Match>
			<Match when={at("leaving")}>
				{(leaving) => (
					<p class="au-busy" role="status">
						{leaving().words}
					</p>
				)}
			</Match>
			<Match when={at("choices")}>
				{(choices) => (
					<Choices
						authorization={authorization()}
						options={choices().options}
						selection={choices().selection}
						refused={choices().refused}
						focus={choices().focus}
						unpaid={unpaid()}
						session={session()}
						busy={busy()}
						effects={props.effects}
						onSelect={(selection) => choose(choices().options, selection)}
						onApprove={(approved) => press(() => approve(approved))}
						onDeny={() => press(deny)}
						onSignOut={useAnother}
						onAgain={again}
					/>
				)}
			</Match>
			{/* A new one each time, whose timers are its own. */}
			<Match when={at("held")} keyed>
				{(held) => (
					<Held
						host={props.host}
						authorization={authorization()}
						repository={repository()}
						steps={steps()}
						code={held.code}
						end={held.end}
						focus={held.focus}
						ahead={ahead() ?? 0}
						unpaid={unpaid()}
						effects={props.effects}
						read={read}
						claim={claim}
						// The code in hand stays, so no load.
						onAgain={() => press(readOptions)}
						busy={busy()}
						onLeave={(to) => leave(RETURNING, to)}
						onRefused={(reply) => press(() => refuse(reply))}
						onMoved={() => press(() => load(undefined, true))}
					/>
				)}
			</Match>
			<Match when={at("signed out")}>
				{(signedOut) => (
					<SignedOut
						uuid={props.uuid}
						authorization={authorization()}
						focus={signedOut().focus}
						failure={denial()}
						busy={busy()}
						onDeny={() => press(deny)}
					/>
				)}
			</Match>
			<Match when={at("closed")}>
				{(closed) => (
					<Closed
						uuid={props.uuid}
						end={closed().end}
						focus={closed().focus}
						paid={closed().paid}
						unpaid={unpaid()}
						host={props.host}
						isSignedIn={session() !== undefined}
						busy={busy()}
						copy={props.effects.copy}
						continueTo={next(SETUP_PATH)}
						onSignOut={useAnother}
						onAgain={again}
					/>
				)}
			</Match>
			<Match when={at("failed")}>
				{(failed) => (
					<Closed
						uuid={props.uuid}
						failure={failed().text}
						focus={false}
						host={props.host}
						isSignedIn={session() !== undefined}
						busy={busy()}
						copy={props.effects.copy}
						continueTo={next(SETUP_PATH)}
						onSignOut={useAnother}
						onAgain={again}
					/>
				)}
			</Match>
		</Switch>
	);
};

export default Setup;

/** Which row a refusal is about, by the options as they are now. */
const refusalFor = (
	{ code, message }: Refused,
	options: JsonSetupOptions,
): Refusal => {
	switch (code) {
		case "project_not_found":
		case "organization_not_found":
			return { row: "project", text: DELETED };
		case "permission_denied":
			return { row: "project", text: NO_ACCESS };
		case "plan_required":
			return { row: "plan", text: "Plan ended" };
		case "setup_refused": {
			const made = madeBefore(options, message);
			if (made) {
				return { row: "project", text: made };
			}
		}
	}
	return { row: "form", text: message || UNREACHABLE };
};
