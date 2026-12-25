import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Dialog from "@bencherdev/ui/Dialog";
import Heading from "@bencherdev/ui/Heading";
import Icon from "@bencherdev/ui/Icon";
import Skeleton from "@bencherdev/ui/Skeleton";
import Table from "@bencherdev/ui/Table";
import TextInput from "@bencherdev/ui/TextInput";
import Truncate from "@bencherdev/ui/Truncate";
import { useLocation, useNavigate, useParams } from "@solidjs/router";
import { useQueryClient } from "@tanstack/solid-query";
import {
	For,
	type JSX,
	Match,
	Show,
	Suspense,
	Switch,
	createSignal,
	lazy,
	onMount,
} from "solid-js";
import type {
	JsonCardDetails,
	JsonCheckout,
	JsonLicense,
	JsonLicensePeak,
	JsonPlan,
	JsonPlanPortal,
	JsonUpdatePlan,
} from "../../types/bencher";
import { useAccount } from "../account/context";
import { ApiError } from "../api";
import {
	BARE_METAL_RATE,
	away,
	bandIndex,
	bands,
	bareMetalRate,
	bareMetalUsd,
	cardExpiry,
	cardName,
	estimate,
	expired,
	fullDay,
	inGrace,
	manageQuery,
	type Plan,
	period,
	shortDay,
	type Usage,
	usageQuery,
	usd,
	withoutPayer,
} from "../organization/billing";
import type { Enrollment } from "../organization/checkout";
import { consoleUserQuery } from "../queries";
import { useQueryResult } from "../query";
import {
	Frame,
	OrganizationNotFound,
	failureOf,
	organizationIn,
	organizationQuery,
	refused,
} from "./OrgGeneral";
import { formatCount } from "../plot/count";

const CONTACT = "https://calendly.com/bencher/demo";
const PAYMENT_REQUIRED = 402;

/** The organization's plan, usage, and payment method, or its license when self-hosted. */
const OrgBilling = () => {
	const { api, reader } = useAccount();
	const params = useParams();
	const key = () => params.organization ?? "";
	const organization = useQueryResult(() => organizationQuery(api, key()));
	const manage = useQueryResult(() => manageQuery(api, key()));
	const { enrollment, recorded } = useCheckoutReturn(key);
	// The API shows usage only to a reader who manages the organization, and Stripe's return reads it once the plan is recorded.
	const usage = useQueryResult(() => ({
		...usageQuery(api, key()),
		enabled:
			manage().data !== false &&
			(enrollment()?.status !== "enrolling" || recorded()),
	}));
	// Only read: an organization the reader has seen names the rail at once.
	const bootstrap = useQueryResult(() => ({
		...consoleUserQuery(api, reader().uuid),
		enabled: false,
	}));
	const name = () =>
		organization().data?.name ?? organizationIn(bootstrap().data, key())?.name;
	// An expired or invalid license answers 402, and its key still needs replacing.
	const unlicensed = () => {
		const error = usage().error;
		return error instanceof ApiError && error.status === PAYMENT_REQUIRED;
	};
	return (
		<Frame organization={key()} name={name()} section="billing">
			<div class="sethead">
				<div class="ph-title">
					<div class="crumb-line">
						Settings<span aria-hidden="true">/</span>
					</div>
					<Heading level={1} size="xl">
						Billing
					</Heading>
				</div>
			</div>
			<Show when={enrollment()?.status === "enrolled"}>
				<Banner status="success" role="status">
					Enrolled in Pro
				</Banner>
			</Show>
			<Show when={enrollment()?.status === "failed"}>
				<Banner status="error" role="alert">
					{failureOf(
						enrollment()?.error,
						"Bencher did not record the Pro plan",
					)}
				</Banner>
			</Show>
			<Switch fallback={<Skeleton size="card" />}>
				<Match when={enrollment()?.status === "enrolling"}>
					<Skeleton size="card" />
				</Match>
				<Match when={refused(organization().error)}>
					<OrganizationNotFound />
				</Match>
				<Match when={manage().data === false}>{null}</Match>
				{/* The cards name the organization, so they wait until a read of it has answered or failed once. The start of a later read keeps them. */}
				<Match
					when={
						manage().data &&
						(organization().isFetched || organization().failureReason) &&
						usage().data
					}
				>
					{(shown) => (
						<UsageView
							usage={shown()}
							name={name() ?? key()}
							stored={organization().data?.license ?? ""}
						/>
					)}
				</Match>
				<Match when={manage().data && unlicensed() && organization().data}>
					{(shown) => (
						<LicenseKey
							uuid={shown().uuid}
							current={shown().license ?? ""}
							editable
						/>
					)}
				</Match>
				<Match when={manage().error ?? (manage().data && usage().error)}>
					<Banner status="error" role="alert" class="load-error">
						<span class="grow">Billing did not load</span>
						<Button
							size="sm"
							onClick={() => {
								manage().refetch();
								usage().refetch();
							}}
						>
							Retry
						</Button>
					</Banner>
				</Match>
			</Switch>
		</Frame>
	);
};

export default OrgBilling;

// The usage alerts load this chunk rather than split these into one of their own.
export { estimate, price } from "../organization/billing";

/** Stripe's return: its handler loads only with one, records the plan once, and says how that went. */
const useCheckoutReturn = (organization: () => string) => {
	const { api } = useAccount();
	const client = useQueryClient();
	const location = useLocation();
	const navigate = useNavigate();
	const search = location.search;
	const [enrollment, setEnrollment] = createSignal<Enrollment | undefined>(
		new URLSearchParams(search).has("checkout")
			? { status: "enrolling" }
			: undefined,
	);
	const [recorded, setRecorded] = createSignal(false);
	onMount(() => {
		if (!enrollment()) {
			return;
		}
		// Off the link first, so a reload does not record the plan again; relative to the router's base.
		navigate(`/organizations/${organization()}/billing`, { replace: true });
		// Reading only its export spares the bundler a namespace object, whose helper it would load from an unrelated chunk.
		import("../organization/checkout")
			.then(({ recordCheckout }) =>
				recordCheckout(
					api,
					organization(),
					search,
					() => {
						// The page's read that this starts and the read below are one request.
						setRecorded(true);
						// A read that fails leaves its error in the cache for the page to show.
						return client.fetchQuery(usageQuery(api, organization())).then(
							() => undefined,
							() => undefined,
						);
					},
					setEnrollment,
				),
			)
			.catch((error) => setEnrollment({ status: "failed", error }));
	});
	return { enrollment, recorded };
};

/** The organization's usage; `stored` is the license key it holds, which the API reads as Free when it is not valid. */
const UsageView = (props: { usage: Usage; name: string; stored: string }) => {
	// Compared as text, so the generated enums stay out of the page.
	const kind = (): string => props.usage.kind;
	return (
		<Switch>
			<Match when={kind() === "cloud_free"}>
				<Plans organization={props.usage.organization} />
				<ThisMonth usage={props.usage} />
			</Match>
			<Match when={kind() === "cloud_metered" && props.usage.plan}>
				{(plan) => <Paid usage={props.usage} plan={plan()} name={props.name} />}
			</Match>
			<Match when={props.usage.license}>
				{(license) => (
					<>
						<License usage={props.usage} license={license()} />
						<Show when={props.usage.plan}>
							{(plan) => (
								<Payment
									organization={props.usage.organization}
									card={plan().card}
									collectionMethod={plan().collection_method}
								/>
							)}
						</Show>
						<LicenseKey
							uuid={license().organization}
							current={license().key}
							editable={kind() === "self_hosted_licensed"}
						/>
					</>
				)}
			</Match>
			<Match when={kind() === "cloud_self_hosted_licensed" && props.usage.plan}>
				{(plan) => (
					<>
						<section class="setcard" aria-labelledby="sec-lic">
							<div class="setcard-head">
								<h2 class="seclabel" id="sec-lic">
									Enterprise License
								</h2>
								<span class="spacer" />
								<span class="muted sm">
									{period(
										plan().current_period_start,
										plan().current_period_end,
									)}
								</span>
							</div>
						</section>
						<Payment
							organization={props.usage.organization}
							card={plan().card}
							collectionMethod={plan().collection_method}
						/>
						<section class="setcard" aria-labelledby="sec-key">
							<div class="setcard-head">
								<h2 class="seclabel" id="sec-key">
									License key
								</h2>
								<span class="set-status">No license</span>
							</div>
						</section>
					</>
				)}
			</Match>
			<Match when={kind() === "self_hosted_free"}>
				<ThisMonth usage={props.usage} />
				<LicenseKey
					uuid={props.usage.organization}
					current={props.stored}
					editable
					invalid={props.stored !== ""}
				/>
			</Match>
		</Switch>
	);
};

// Loaded for a plan with an alert to set, in the space the page holds for it.
const UsageAlerts = lazy(() =>
	import("../organization/UsageAlerts").catch(() => ({
		default: () => (
			<Banner status="error" role="alert">
				Usage alerts did not load
			</Banner>
		),
	})),
);

const levelName = (level: string) =>
	`${level.charAt(0).toUpperCase()}${level.slice(1)}`;

const ContactUs = (props: { size?: "sm" }) => (
	<a
		class="ui-button"
		data-variant="secondary"
		data-size={props.size}
		href={CONTACT}
		target="_blank"
		rel="noreferrer"
	>
		Contact us
	</a>
);

const Stat = (props: { label: string; children: JSX.Element }) => (
	<div class="field">
		<span class="eyebrow">{props.label}</span>
		{props.children}
	</div>
);

const Meter = (props: { used: number; of: number; unit: string }) => (
	<div
		class="meter"
		role="img"
		aria-label={`${formatCount(props.used)} of ${formatCount(props.of)} ${props.unit}`}
	>
		<span
			style={{ width: `${Math.min(100, (props.used / props.of) * 100)}%` }}
		/>
	</div>
);

const Paid = (props: { usage: Usage; plan: Plan; name: string }) => {
	const { api } = useAccount();
	const client = useQueryClient();
	const params = useParams();
	const level = () => levelName(props.plan.level);
	// An Enterprise plan ends with its contract, so its contact takes the place of cancel and resume.
	const enterprise = () => props.plan.level === "enterprise";
	const used = () => props.usage.active_series ?? 0;
	const minutes = () => props.usage.runner_minutes ?? 0;
	const tiers = () => props.plan.tiers ?? [];
	const included = () => tiers()[0]?.up_to;
	const bill = () => estimate(props.plan, used(), minutes());
	const end = () => props.plan.current_period_end;
	const [confirming, setConfirming] = createSignal(false);
	const [busy, setBusy] = createSignal(false);
	const [failure, setFailure] = createSignal<string>();
	let heading: HTMLHeadingElement | undefined;

	/** Change the plan, and show it as the API answers. */
	const change = async (update: JsonUpdatePlan) => {
		const { data } = await api.send<JsonPlan>(
			"PATCH",
			`/v0/organizations/${props.usage.organization}/plan`,
			update,
		);
		const plan = withoutPayer(data);
		client.setQueryData<Usage>(
			usageQuery(api, params.organization ?? "").queryKey,
			(usage) => usage && { ...usage, plan },
		);
		return plan;
	};

	/** Schedule or clear the plan's end with this period. */
	const schedule = async (cancel: boolean) => {
		setBusy(true);
		setFailure(undefined);
		try {
			await change({ cancel_at_period_end: cancel });
			setConfirming(false);
			// The control that held focus is gone.
			heading?.focus();
		} catch (error) {
			setFailure(
				failureOf(
					error,
					cancel
						? "Bencher did not cancel the plan"
						: "Bencher did not resume the plan",
				),
			);
		} finally {
			setBusy(false);
		}
	};

	const close = () => {
		setConfirming(false);
		setFailure(undefined);
	};

	return (
		<>
			<section class="setcard" aria-labelledby="sec-plan">
				<div class="setcard-head">
					<h2
						class="seclabel"
						id="sec-plan"
						tabindex="-1"
						ref={(element) => {
							heading = element;
						}}
					>
						{level()} Plan
					</h2>
					<span class="spacer" />
					<Show
						when={props.plan.cancel_at_period_end}
						fallback={
							<span class="muted sm">
								{period(props.plan.current_period_start, end())}
							</span>
						}
					>
						<span class="toolbar">
							<span class="muted sm">Ends {fullDay(end())}</span>
							<Show when={!enterprise()} fallback={<ContactUs size="sm" />}>
								<Button
									size="sm"
									disabled={busy()}
									onClick={() => schedule(false)}
								>
									Resume plan
								</Button>
							</Show>
						</span>
					</Show>
				</div>
				<div class="setcard-body">
					<Show when={!confirming() && failure()}>
						{(message) => (
							<p class="ferror" role="alert">
								<Truncate text={message()} reveal />
							</p>
						)}
					</Show>
					<div class="stats">
						<Stat label="Active series">
							<span class="figure">
								{formatCount(used())}
								<Show when={included()}>
									{(of) => <small class="muted"> of {formatCount(of())}</small>}
								</Show>
							</span>
							<Show when={included()}>
								{(of) => <Meter used={used()} of={of()} unit="active series" />}
							</Show>
						</Stat>
						<Stat label="Bare metal">
							<span class="figure">
								{formatCount(minutes())} <small class="muted">min</small>
							</span>
							<Show when={props.plan.runner_minute}>
								{(rate) => (
									<span class="muted sm">
										{usd(bareMetalUsd(minutes(), rate()))} at{" "}
										{bareMetalRate(rate())}
									</span>
								)}
							</Show>
						</Stat>
						<Stat label="Estimated bill">
							<span class="figure">
								{bill() === undefined ? "-" : usd(bill() ?? 0)}
							</span>
							<span class="muted sm">Charged {shortDay(end())}</span>
						</Stat>
					</div>
					<Show when={tiers().length}>
						<Table aria-label={`${level()} price bands`}>
							<thead>
								<tr>
									<th scope="col">Active series</th>
									<th scope="col">Price</th>
									<th scope="col">
										<span class="sr-only">Now</span>
									</th>
								</tr>
							</thead>
							<tbody>
								<For each={bands(tiers(), props.plan.level)}>
									{(band, index) => {
										const now = () => index() === bandIndex(tiers(), used());
										return (
											<tr>
												<td>{now() ? <b>{band.range}</b> : band.range}</td>
												<td>
													{band.contact ? (
														<div class="toolbar">
															{band.price}{" "}
															<a
																class="lnk"
																href={CONTACT}
																target="_blank"
																rel="noreferrer"
															>
																Get in touch
															</a>
														</div>
													) : (
														(band.price ?? "-")
													)}
												</td>
												<td class="act">
													<Show when={now()}>
														<span class="newtag">This period</span>
													</Show>
												</td>
											</tr>
										);
									}}
								</For>
							</tbody>
						</Table>
					</Show>
				</div>
			</section>
			<Show when={props.plan.bare_metal_alert}>
				<Suspense fallback={<Skeleton size="card" class="hold-alerts" />}>
					<UsageAlerts plan={props.plan} series={used()} save={change} />
				</Suspense>
			</Show>
			<Payment
				organization={props.usage.organization}
				card={props.plan.card}
				collectionMethod={props.plan.collection_method}
			/>
			<Show when={!props.plan.cancel_at_period_end}>
				<section class="setcard danger" aria-labelledby="sec-danger">
					<div class="setcard-head">
						<h2 class="seclabel danger" id="sec-danger">
							Danger
						</h2>
					</div>
					<div class="setcard-body">
						<div class="danger-row">
							<div class="grow">
								<h3>Cancel plan</h3>
								<Show when={!enterprise()}>
									<p id="dz-cancel" class="muted">
										{level()} ends with this period on {fullDay(end())}, and{" "}
										{props.name} moves to the Free plan.
									</p>
								</Show>
							</div>
							<Show when={!enterprise()} fallback={<ContactUs />}>
								<Button
									variant="danger"
									aria-haspopup="dialog"
									aria-describedby="dz-cancel"
									onClick={() => setConfirming(true)}
								>
									Cancel plan
								</Button>
							</Show>
						</div>
					</div>
					<Show when={confirming()}>
						<Dialog
							role="alertdialog"
							aria-labelledby="cx-title"
							aria-describedby="cx-desc"
							onDismiss={close}
						>
							<div class="ui-dialog-head">
								<h2 id="cx-title">Cancel {level()}?</h2>
								<Button
									variant="ghost"
									iconOnly
									aria-label="Close"
									onClick={close}
								>
									<Icon name="close" />
								</Button>
							</div>
							<div class="ui-dialog-body">
								<p id="cx-desc" class="text2">
									Private projects lock on {shortDay(end())}.
								</p>
								<Show when={failure()}>
									{(message) => (
										<p class="ferror" role="alert">
											<Truncate text={message()} reveal />
										</p>
									)}
								</Show>
							</div>
							<div class="ui-dialog-foot">
								<Button onClick={close}>Keep {level()}</Button>
								<Button
									variant="destructive"
									disabled={busy()}
									onClick={() => schedule(true)}
								>
									Cancel {level()}
								</Button>
							</div>
						</Dialog>
					</Show>
				</section>
			</Show>
		</>
	);
};

const Payment = (props: {
	organization: string;
	card?: JsonCardDetails | null | undefined;
	/** Compared as text, so the generated enums stay out of the page. */
	collectionMethod: string;
}) => {
	const { api } = useAccount();
	const [opening, setOpening] = createSignal(false);
	const [failure, setFailure] = createSignal<string>();
	const update = async () => {
		setOpening(true);
		setFailure(undefined);
		try {
			const { data } = await api.send<JsonPlanPortal>(
				"POST",
				`/v0/organizations/${props.organization}/plan/portal`,
			);
			away.to(data.url);
		} catch (error) {
			setFailure(failureOf(error, "Bencher did not open the billing portal"));
			setOpening(false);
		}
	};
	return (
		<section class="setcard" aria-labelledby="sec-pay">
			<div class="setcard-head">
				<h2 class="seclabel" id="sec-pay">
					Payment method
				</h2>
			</div>
			<div class="setcard-body">
				<div class="toolbar">
					<Show
						when={props.card}
						fallback={
							<b>
								{props.collectionMethod === "send_invoice"
									? "Invoice"
									: "Automatic payment"}
							</b>
						}
					>
						{(card) => (
							<div>
								<b>{cardName(card())}</b>
								<div class="muted sm">{cardExpiry(card())}</div>
							</div>
						)}
					</Show>
					<span class="spacer" />
					<Button disabled={opening()} onClick={update}>
						{props.card ? "Update card" : "Manage billing"}
					</Button>
				</div>
				<Show when={failure()}>
					{(message) => (
						<p class="ferror" role="alert">
							<Truncate text={message()} reveal />
						</p>
					)}
				</Show>
			</div>
		</section>
	);
};

/** The plans an organization on Free can move to. */
const Plans = (props: { organization: string }) => {
	const { api } = useAccount();
	const client = useQueryClient();
	const [starting, setStarting] = createSignal(false);
	const [failure, setFailure] = createSignal<string>();
	const start = async () => {
		setStarting(true);
		setFailure(undefined);
		try {
			const { data } = await api.send<JsonCheckout>("POST", "/v0/checkout", {
				organization: props.organization,
			});
			away.to(data.url);
		} catch (error) {
			setFailure(failureOf(error, "Bencher did not start the checkout"));
			setStarting(false);
		}
	};
	// The pricing page's Pro leads here to start the checkout, once.
	const location = useLocation();
	const navigate = useNavigate();
	const params = useParams();
	onMount(async () => {
		if (new URLSearchParams(location.search).get("plan") !== "pro") {
			return;
		}
		// Relative to the router's base.
		navigate(`/organizations/${params.organization}/billing`, {
			replace: true,
		});
		// The cached plan may predate one bought elsewhere, so only this visit's read starts it.
		const fresh = await client
			.fetchQuery(usageQuery(api, params.organization ?? ""))
			.catch(() => undefined);
		const kind: string | undefined = fresh?.kind;
		if (kind === "cloud_free") {
			start();
		}
	});
	const card = (
		id: string,
		name: string,
		price: JSX.Element,
		features: string[],
		action?: JSX.Element,
	) => (
		<article class="setcard setcard-body" aria-labelledby={`plan-${id}`}>
			<div class="toolbar">
				<Heading level={3} id={`plan-${id}`}>
					{name}
				</Heading>
				<Show when={id === "free"}>
					<span class="spacer" />
					<span class="newtag">Current</span>
				</Show>
			</div>
			<span class="figure">{price}</span>
			<ul class="spacer text2 sm">
				<For each={features}>{(feature) => <li>{feature}</li>}</For>
			</ul>
			{action}
		</article>
	);
	return (
		<section class="setbody tight" aria-labelledby="sec-plans">
			<h2 class="seclabel" id="sec-plans">
				Plan
			</h2>
			<div class="stats">
				{card(
					"free",
					"Free",
					<>
						$0 <small class="muted">a month</small>
					</>,
					["Public projects", "1 bare metal job, 5 min"],
				)}
				{card(
					"pro",
					"Pro",
					<>
						$100 <small class="muted">a month</small>
					</>,
					[
						"250 series",
						"Public and private projects",
						`Bare metal ${BARE_METAL_RATE}`,
					],
					<Button variant="primary" disabled={starting()} onClick={start}>
						Start 1-month free trial
					</Button>,
				)}
				{card(
					"enterprise",
					"Enterprise",
					"Custom",
					["Single sign-on", "Custom bare metal runners"],
					<ContactUs />,
				)}
			</div>
			<Show when={failure()}>
				{(message) => (
					<p class="ferror" role="alert">
						{message()}
					</p>
				)}
			</Show>
		</section>
	);
};

const ThisMonth = (props: { usage: Usage }) => (
	<section class="setcard" aria-labelledby="sec-month">
		<div class="setcard-head">
			<h2 class="seclabel" id="sec-month">
				This month
			</h2>
			<span class="spacer" />
			<span class="muted sm">
				{period(props.usage.start_time, props.usage.end_time)}
			</span>
		</div>
		<div class="setcard-body">
			<div class="stats">
				<Stat label="Metrics">
					<span class="figure">{formatCount(props.usage.metrics ?? 0)}</span>
				</Stat>
				<Stat label="Bare metal">
					<span class="figure">
						{formatCount(props.usage.runner_minutes ?? 0)}{" "}
						<small class="muted">min</small>
					</span>
				</Stat>
				<Show when={props.usage.previous_peak}>
					{(peak) => <LastTerm peak={peak()} />}
				</Show>
			</div>
		</div>
	</section>
);

/** The peak of the term before, which a renewal is trued up against. */
const LastTerm = (props: { peak: JsonLicensePeak }) => (
	<Stat label="Last term">
		<span class="figure">{formatCount(props.peak.active_series)}</span>
		<span class="muted sm">
			{fullDay(props.peak.seen)}, term ended {fullDay(props.peak.term_end)}
		</span>
	</Stat>
);

/** Every license is Enterprise: its term, whether it is in its grace or expired by the server's time, at which the usage ends, and on Self-Hosted its active series against its own, with the peak. */
const License = (props: { usage: Usage; license: JsonLicense }) => (
	<section class="setcard" aria-labelledby="sec-lic">
		<div class="setcard-head">
			<h2 class="seclabel" id="sec-lic">
				Enterprise License
			</h2>
			<span class="spacer" />
			<span class="muted sm">
				{period(props.license.issued_at, props.license.term_end)}
			</span>
		</div>
		<div class="setcard-body">
			<Switch>
				<Match when={expired(props.license, props.usage.end_time)}>
					<Banner status="error" role="status">
						The license expired {fullDay(props.license.expiration)}.
					</Banner>
				</Match>
				<Match when={inGrace(props.license, props.usage.end_time)}>
					<Banner status="warning" role="status">
						The term ended {fullDay(props.license.term_end)}. The license
						expires {fullDay(props.license.expiration)}.
					</Banner>
				</Match>
			</Switch>
			{/* Bencher Cloud keeps a license for a Self-Hosted server to copy, and counts nothing for it. */}
			<Show
				when={props.usage.active_series != null}
				fallback={
					<div class="stats">
						<Stat label="Benchmark Series">
							<span class="figure">{formatCount(props.license.series)}</span>
						</Stat>
						<Stat label="Term ends">
							<span class="figure">{fullDay(props.license.term_end)}</span>
						</Stat>
						<Stat label="Expires">
							<span class="figure">{fullDay(props.license.expiration)}</span>
						</Stat>
					</div>
				}
			>
				<div class="stats">
					<Stat label="Active series">
						<span class="figure">
							{formatCount(props.usage.active_series ?? 0)}
							<small class="muted">
								{" "}
								of {formatCount(props.license.series)}
							</small>
						</span>
						<Meter
							used={props.usage.active_series ?? 0}
							of={props.license.series}
							unit="active series"
						/>
					</Stat>
					<Stat label="Peak">
						<Show
							when={props.usage.peak}
							fallback={<span class="figure">-</span>}
						>
							{(peak) => (
								<>
									<span class="figure">
										{formatCount(peak().active_series)}
									</span>
									<span class="muted sm">{fullDay(peak().seen)}</span>
								</>
							)}
						</Show>
					</Stat>
					<Show when={props.usage.previous_peak}>
						{(peak) => <LastTerm peak={peak()} />}
					</Show>
					<Stat label="Bare metal">
						<span class="figure">
							{formatCount(props.usage.runner_minutes ?? 0)}{" "}
							<small class="muted">min</small>
						</span>
					</Stat>
				</div>
			</Show>
		</div>
	</section>
);

/** A button that copies `text`, named for `what` it copies. */
const Copy = (props: { text: string; what: string }) => {
	const [copied, setCopied] = createSignal(false);
	return (
		<Button
			size="sm"
			aria-label={`${copied() ? "Copied" : "Copy"} the ${props.what}`}
			onClick={() =>
				navigator.clipboard.writeText(props.text).then(
					() => setCopied(true),
					() => setCopied(false),
				)
			}
		>
			{copied() ? "Copied" : "Copy"}
		</Button>
	);
};

/** The organization's UUID, which a license is issued for, then the key itself. */
const LicenseKey = (props: {
	/** The organization the license is issued for. */
	uuid: string;
	current: string;
	editable: boolean;
	/** The key is one the API does not take as a valid license. */
	invalid?: boolean;
}) => {
	const { api } = useAccount();
	const client = useQueryClient();
	const params = useParams();
	const current = () => props.current;
	const licensed = () => current() !== "";
	// The stored key until the reader edits it, as the organization's read may answer later.
	const [edited, setEdited] = createSignal<string>();
	const draft = () => edited() ?? current();
	const [saving, setSaving] = createSignal(false);
	const [failure, setFailure] = createSignal<string>();
	const changed = () => draft().trim() !== "" && draft().trim() !== current();
	const save = async () => {
		setSaving(true);
		setFailure(undefined);
		try {
			await api.send("PATCH", `/v0/organizations/${props.uuid}`, {
				license: draft().trim(),
			});
			await client.invalidateQueries({
				queryKey: usageQuery(api, params.organization ?? "").queryKey,
			});
		} catch (error) {
			setFailure(failureOf(error, "Bencher did not save the license key"));
		} finally {
			setSaving(false);
		}
	};
	const uuid = () => props.uuid;
	return (
		<section class="setcard" aria-labelledby="sec-key">
			<div class="setcard-head">
				<h2 class="seclabel" id="sec-key">
					{licensed() ? "License key" : "License"}
				</h2>
				<Show when={props.invalid}>
					<span class="set-status">Not valid</span>
				</Show>
				<Show when={!licensed()}>
					<span class="spacer" />
					<ContactUs size="sm" />
				</Show>
			</div>
			<div class="formrows">
				<div class="formrow">
					<div class="fl">
						<span>
							{props.editable
								? "Organization UUID"
								: "Self-Hosted organization UUID"}
						</span>
					</div>
					<div class="fvalue">
						<span class="mono">{uuid()}</span>
						<Copy text={uuid()} what="organization UUID" />
					</div>
				</div>
				<div class="formrow">
					<div class="fl">
						<label for="f-license">License key</label>
					</div>
					<div class="field">
						<div class="toolbar">
							<TextInput
								id="f-license"
								class="mono spacer"
								value={draft()}
								onInput={(event) => {
									setEdited(event.currentTarget.value);
									setFailure(undefined);
								}}
								readOnly={!props.editable}
								autocomplete="off"
								spellcheck={false}
							/>
							<Show
								when={props.editable}
								fallback={<Copy text={current()} what="license key" />}
							>
								<Button
									variant={licensed() ? "secondary" : "primary"}
									disabled={saving() || !changed()}
									onClick={save}
								>
									{licensed() ? "Replace key" : "Save key"}
								</Button>
							</Show>
						</div>
						<Show when={failure()}>
							{(message) => (
								<p class="ferror" role="alert">
									{message()}
								</p>
							)}
						</Show>
					</div>
				</div>
			</div>
		</section>
	);
};
