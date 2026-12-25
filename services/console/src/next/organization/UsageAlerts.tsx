import Button from "@bencherdev/ui/Button";
import Icon from "@bencherdev/ui/Icon";
import Segmented from "@bencherdev/ui/Segmented";
import TextInput from "@bencherdev/ui/TextInput";
import Truncate from "@bencherdev/ui/Truncate";
import { Show, createEffect, createMemo, createSignal, on } from "solid-js";
import type { JsonBareMetalAlert, JsonUpdatePlan } from "../../types/bencher";
import { estimate, price } from "../pages/OrgBilling";
import { failureOf } from "../pages/OrgGeneral";
import type { Plan } from "./billing";
import { tierCents } from "./tierPrice";

const CHOICES = [
	{ value: "tier", label: "Tier price" },
	{ value: "amount", label: "Amount" },
	{ value: "never", label: "Off" },
] as const;

/** The form as the reader has it. */
interface Draft {
	kind: JsonBareMetalAlert["kind"];
	dollars: string;
}

const draftOf = (alert: JsonBareMetalAlert): Draft => ({
	kind: alert.kind,
	dollars: alert.kind === "amount" ? price(alert.amount) : "",
});

const MAX_CENTS = 2 ** 32 - 1;
/** An amount, whose commas part groups of 3 digits, such as "$1,000.50". */
const DOLLARS = /^\$?((?:\d+|\d{1,3}(?:,\d{3})+)(?:\.\d{1,2})?)$/;

/** Whole cents above zero, or nothing for a text that is no such amount. */
const centsOf = (dollars: string) => {
	const [, plain] = DOLLARS.exec(dollars.trim()) ?? [];
	const cents = plain ? Math.round(Number(plain.replaceAll(",", "")) * 100) : 0;
	return cents > 0 && cents <= MAX_CENTS ? cents : undefined;
};

/** The alert the form asks for, or nothing while its amount is not one. */
const alertOf = ({ kind, dollars }: Draft): JsonBareMetalAlert | undefined => {
	if (kind !== "amount") {
		return { kind };
	}
	const amount = centsOf(dollars);
	return amount === undefined ? undefined : { kind, amount };
};

const same = (
	a: JsonBareMetalAlert | undefined,
	b: JsonBareMetalAlert | undefined,
) => a?.kind === b?.kind && a?.amount === b?.amount;

/** What bare metal has to cost in a billing period before Bencher emails the organization's Leaders. */
const UsageAlerts = (props: {
	/** A plan with an alert to set. */
	plan: Plan;
	/** The period's active series. */
	series: number;
	save: (change: JsonUpdatePlan) => Promise<Plan>;
}) => {
	const saved = createMemo(
		(): JsonBareMetalAlert => props.plan.bare_metal_alert ?? { kind: "tier" },
		undefined,
		{ equals: same },
	);
	const [draft, setDraft] = createSignal(draftOf(saved()));
	const [failure, setFailure] = createSignal<string>();
	const [justSaved, setJustSaved] = createSignal(false);
	const [saving, setSaving] = createSignal(false);
	const alert = createMemo(() => alertOf(draft()));
	const changed = () => !same(alert(), saved());
	/** What the tier price stands for now. */
	const tier = () =>
		draft().kind === "tier"
			? tierCents(props.plan.tiers, props.series, (series) =>
					estimate({ ...props.plan, status: "active" }, series, 0),
				)
			: undefined;

	// A change made elsewhere reaches a form the reader has not touched.
	createEffect(
		on(saved, (next, previous) => {
			if (previous && !saving() && !failure() && same(alert(), previous)) {
				setDraft(draftOf(next));
			}
		}),
	);

	const edit = (change: Partial<Draft>) => {
		setDraft((current) => ({ ...current, ...change }));
		setJustSaved(false);
		setFailure(undefined);
	};
	const problem = () =>
		draft().dollars.trim() && !alert()
			? "A dollar amount above zero"
			: undefined;

	let heading: HTMLHeadingElement | undefined;
	let foot: HTMLDivElement | undefined;
	// Save disables itself and Discard goes away, so focus on either moves to
	// the form's heading first rather than falling to the page.
	const holdFocus = () => {
		if (foot?.contains(document.activeElement)) {
			heading?.focus();
		}
	};

	const submit = async (event: SubmitEvent) => {
		event.preventDefault();
		const next = alert();
		if (!next || saving() || !changed()) {
			return;
		}
		holdFocus();
		setSaving(true);
		setFailure(undefined);
		try {
			const plan = await props.save({ bare_metal_alert: next });
			setDraft(draftOf(plan.bare_metal_alert ?? next));
			setJustSaved(true);
		} catch (error) {
			setFailure(failureOf(error, "Bencher did not save the changes"));
		} finally {
			setSaving(false);
		}
	};

	return (
		<form class="setcard" aria-labelledby="sec-alerts" onSubmit={submit}>
			<div class="setcard-head">
				<h2
					class="seclabel"
					id="sec-alerts"
					tabindex="-1"
					ref={(element) => {
						heading = element;
					}}
				>
					Usage alerts
				</h2>
			</div>
			<div class="formrows">
				<div class="formrow">
					<div class="fl">
						<span id="l-bare-metal">Bare metal</span>
					</div>
					<div class="field">
						<div class="fvalue" style={{ "flex-wrap": "wrap" }}>
							<Segmented
								name="bare_metal_alert"
								aria-labelledby="l-bare-metal"
								options={CHOICES}
								value={draft().kind}
								onChange={(kind) => edit({ kind })}
							/>
							{/* The field keeps its place whatever the choice, so the card keeps its height. */}
							<div
								style={{
									display: "grid",
									"align-items": "center",
									flex: "1 1 112px",
								}}
							>
								<TextInput
									style={{
										"grid-area": "1 / 1",
										visibility:
											draft().kind === "amount" ? "visible" : "hidden",
									}}
									aria-label="Amount in dollars"
									aria-describedby="e-bare-metal"
									aria-invalid={problem() ? true : undefined}
									inputmode="decimal"
									autocomplete="off"
									placeholder="$"
									value={draft().dollars}
									onInput={(event) =>
										edit({ dollars: event.currentTarget.value })
									}
								/>
								<Show when={tier()}>
									{(cents) => (
										<span style={{ "grid-area": "1 / 1" }}>
											{price(cents())}
										</span>
									)}
								</Show>
							</div>
						</div>
						<Show when={problem()}>
							{(message) => (
								<p class="ferror" id="e-bare-metal">
									{message()}
								</p>
							)}
						</Show>
					</div>
				</div>
			</div>
			<div
				class="setcard-foot"
				ref={(element) => {
					foot = element;
				}}
			>
				<span class="set-status" role="status">
					<Show when={justSaved()}>
						<Icon name="check" />
						Saved
					</Show>
				</span>
				<Show when={failure()}>
					{(message) => (
						<p class="ferror" role="alert">
							<Truncate text={message()} reveal />
						</p>
					)}
				</Show>
				<span class="spacer" />
				<Show when={changed()}>
					<Button
						onClick={() => {
							holdFocus();
							setDraft(draftOf(saved()));
							setFailure(undefined);
						}}
					>
						Discard
					</Button>
				</Show>
				<Button
					type="submit"
					variant="primary"
					disabled={!alert() || saving() || !changed()}
				>
					Save changes
				</Button>
			</div>
		</form>
	);
};

export default UsageAlerts;
