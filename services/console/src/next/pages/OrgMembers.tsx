import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Dialog from "@bencherdev/ui/Dialog";
import Heading from "@bencherdev/ui/Heading";
import Icon from "@bencherdev/ui/Icon";
import Skeleton from "@bencherdev/ui/Skeleton";
import Table from "@bencherdev/ui/Table";
import TextInput from "@bencherdev/ui/TextInput";
import Truncate from "@bencherdev/ui/Truncate";
import { useParams } from "@solidjs/router";
import { useQueryClient } from "@tanstack/solid-query";
import { For, Match, Show, Switch, createSignal } from "solid-js";
import type {
	JsonInvite,
	JsonMember,
	JsonOrganization,
} from "../../types/bencher";
import { useAccount } from "../account/context";
import {
	type Roles,
	added,
	expires,
	invite,
	invitesQuery,
	memberCount,
	memberList,
	removeMember,
	resendInvite,
	revokeInvite,
	rolesQuery,
	sendable,
} from "../organization/members";
import { formatCount } from "../plot/count";
import type { Paged } from "../list/paged";
import { MoreRows, Spacer } from "../list/TableRows";
import { GAP, useKeptRows } from "../list/kept";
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

/** The organization's members, with Invite and Remove, and its single sign-on. */
const OrgMembers = () => {
	const { api, reader } = useAccount();
	const client = useQueryClient();
	const params = useParams();
	const key = () => params.organization ?? "";
	const organization = useQueryResult(() => organizationQuery(api, key()));
	const members = memberList(api, key);
	const roles = useQueryResult(() => rolesQuery(api, key()));
	// Read beside the permissions, in the page's one round; only a reader who may invite sees them.
	const invites = useQueryResult(() => invitesQuery(api, key()));
	// Only read: an organization the reader has seen names the rail at once.
	const bootstrap = useQueryResult(() => ({
		...consoleUserQuery(api, reader().uuid),
		enabled: false,
	}));
	const name = () =>
		organization().data?.name ?? organizationIn(bootstrap().data, key())?.name;
	// Single sign-on is only on the organization itself, so nothing draws before it; and for a
	// reader who may invite, the pending invites draw above the members, so nothing draws before
	// they are in or refused.
	const ready = () => {
		const shown = organization().data;
		const may = roles().data;
		return shown &&
			members.first().data &&
			may &&
			!(may.invite && invites().isPending)
			? { organization: shown, roles: may }
			: undefined;
	};
	const [note, setNote] = createSignal("");
	const [failure, setFailure] = createSignal("");
	const [target, setTarget] = createSignal<JsonMember>();
	let heading: HTMLHeadingElement | undefined;

	/** Make `change` to an invitation and say `done`, or why not, then list the invitations again. */
	const changeInvite = async (
		change: () => Promise<unknown>,
		done: string,
		refused: string,
	) => {
		setNote("");
		setFailure("");
		try {
			await change();
			setNote(done);
		} catch (error) {
			setFailure(failureOf(error, refused));
		}
		client.invalidateQueries({
			queryKey: invitesQuery(api, key()).queryKey,
		});
	};

	const remove = async (member: JsonMember) => {
		setNote("");
		setFailure("");
		try {
			await removeMember(api, client, key(), member.uuid);
			members.refill();
			setNote("Removed");
			// The row whose Remove held focus is gone.
			heading?.focus();
		} catch (error) {
			setFailure(failureOf(error, "Not removed"));
		}
	};

	return (
		<Frame organization={key()} name={name()} section="members">
			<div class="sethead">
				<div class="ph-title">
					<div class="crumb-line">
						Settings<span aria-hidden="true">/</span>
					</div>
					<Heading
						level={1}
						size="xl"
						tabindex={-1}
						ref={(element: HTMLHeadingElement) => {
							heading = element;
						}}
					>
						Members
					</Heading>
					<p class="ph-sub">
						{members.first().data
							? memberCount(members.total() ?? 0)
							: "\u00a0"}
					</p>
				</div>
				<div class="ph-actions">
					<span class="set-status" role="status">
						<Show when={note()}>
							<Icon name="check" />
							<Truncate text={note()} reveal />
						</Show>
					</span>
				</div>
			</div>
			<Show when={failure()}>
				{(message) => (
					<p class="ferror" role="alert">
						<Truncate text={message()} reveal />
					</p>
				)}
			</Show>
			<Show
				when={ready()}
				fallback={
					<Switch fallback={<Skeleton size="card" />}>
						<Match
							when={
								refused(organization().error) || refused(members.first().error)
							}
						>
							<OrganizationNotFound />
						</Match>
						<Match
							when={
								organization().error ?? members.first().error ?? roles().error
							}
						>
							<Banner status="error" role="alert" class="load-error">
								<span class="grow">Members did not load</span>
								<Button
									size="sm"
									onClick={() => {
										organization().refetch();
										members.first().refetch();
										roles().refetch();
									}}
								>
									Retry
								</Button>
							</Banner>
						</Match>
					</Switch>
				}
			>
				{(shown) => (
					<>
						<Show when={shown().roles.invite}>
							<Invite
								organization={key()}
								onSent={(to) => {
									setFailure("");
									setNote(`Invitation sent to ${to}`);
									client.invalidateQueries({
										queryKey: invitesQuery(api, key()).queryKey,
									});
								}}
							/>
							<Show when={invites().data?.total}>
								<PendingInvites
									invites={invites().data?.invites ?? []}
									total={invites().data?.total ?? 0}
									onResend={(pending) =>
										changeInvite(
											() => resendInvite(api, key(), pending.uuid),
											`Invitation sent to ${pending.email}`,
											"Bencher did not send the invitation",
										)
									}
									onRevoke={(pending) =>
										changeInvite(
											() => revokeInvite(api, key(), pending.uuid),
											`Invitation to ${pending.email} revoked`,
											"Not revoked",
										)
									}
								/>
							</Show>
						</Show>
						<MemberTable
							members={members}
							roles={shown().roles}
							reader={reader().uuid}
							onRemove={setTarget}
						/>
						<SingleSignOn organization={shown().organization} />
					</>
				)}
			</Show>
			<Show when={target()} keyed>
				{(member) => (
					<Dialog
						role="alertdialog"
						aria-labelledby="rm-title"
						aria-describedby="rm-desc"
						onDismiss={() => setTarget(undefined)}
					>
						<div class="ui-dialog-head">
							<h2 id="rm-title">Remove {member.name}?</h2>
							<Button
								variant="ghost"
								iconOnly
								aria-label="Close"
								onClick={() => setTarget(undefined)}
							>
								<Icon name="close" />
							</Button>
						</div>
						<div class="ui-dialog-body">
							<p id="rm-desc" class="text2">
								{member.name} ({member.email}) loses access to every project in{" "}
								{name() ?? key()}.
							</p>
						</div>
						<div class="ui-dialog-foot">
							<Button onClick={() => setTarget(undefined)}>Cancel</Button>
							<Button
								variant="destructive"
								onClick={() => {
									setTarget(undefined);
									remove(member);
								}}
							>
								Remove member
							</Button>
						</div>
					</Dialog>
				)}
			</Show>
		</Frame>
	);
};

export default OrgMembers;

const Invite = (props: {
	organization: string;
	onSent: (email: string) => void;
}) => {
	const { api } = useAccount();
	const [email, setEmail] = createSignal("");
	const [sending, setSending] = createSignal(false);
	const [failure, setFailure] = createSignal("");
	let input: HTMLInputElement | undefined;
	const send = async () => {
		const to = email().trim();
		setSending(true);
		setFailure("");
		try {
			await invite(api, props.organization, to);
			setEmail("");
			props.onSent(to);
			// Send invite disables itself once the field is empty.
			input?.focus();
		} catch (error) {
			setFailure(failureOf(error, "Bencher did not send the invitation"));
		} finally {
			setSending(false);
		}
	};
	return (
		<form
			class="setcard"
			aria-labelledby="sec-invite"
			onSubmit={(event) => {
				event.preventDefault();
				if (sendable(email())) {
					send();
				}
			}}
		>
			<div class="setcard-head">
				<h2 class="seclabel" id="sec-invite">
					Invite
				</h2>
			</div>
			<div class="setcard-body">
				<div class="toolbar inrow">
					<label class="sr-only" for="inv-email">
						Email
					</label>
					<TextInput
						id="inv-email"
						type="email"
						value={email()}
						onInput={(event) => {
							setEmail(event.currentTarget.value);
							setFailure("");
						}}
						placeholder="name@company.com"
						autocomplete="off"
						ref={(element: HTMLInputElement) => {
							input = element;
						}}
					/>
					<Button
						type="submit"
						variant="primary"
						disabled={!sendable(email()) || sending()}
					>
						Send invite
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
		</form>
	);
};

/** Each invitation not yet accepted, with who sent it and when it stops working, to send again or end. */
const PendingInvites = (props: {
	invites: JsonInvite[];
	total: number;
	onResend: (pending: JsonInvite) => Promise<void>;
	onRevoke: (pending: JsonInvite) => Promise<void>;
}) => {
	const [busy, setBusy] = createSignal(false);
	const act = (change: () => Promise<void>) => {
		setBusy(true);
		change().finally(() => setBusy(false));
	};
	return (
		<section class="setcard" aria-labelledby="sec-pending">
			<div class="setcard-head">
				<div class="toolbar">
					<h2 class="seclabel" id="sec-pending">
						Pending invites
					</h2>
					<span class="muted sm">{formatCount(props.total)}</span>
				</div>
			</div>
			<Table fold={369} aria-label="Pending invites">
				<thead>
					<tr>
						<th scope="col">Email</th>
						<th scope="col">Invited by</th>
						<th scope="col">Expires</th>
						<th scope="col">
							<span class="sr-only">Actions</span>
						</th>
					</tr>
				</thead>
				<tbody>
					<For each={props.invites}>
						{(pending) => {
							const expiry = expires(pending.expiration, Date.now());
							return (
								<tr>
									<td data-fold="l1" class="wide ui-table-name">
										<span class="ui-parts">
											<b>
												<Truncate text={pending.email} reveal />
											</b>
										</span>
									</td>
									<td data-fold="l2" class="muted ui-table-name">
										<span class="ui-parts">
											<span class="ui-fold-label">Invited by </span>
											<Truncate text={pending.inviter.name} reveal />
										</span>
									</td>
									<td data-fold="n2">
										<Show
											when={expiry.expired}
											fallback={
												<>
													<span class="ui-fold-label">Expires </span>
													{expiry.text}
												</>
											}
										>
											<span class="faint">{expiry.text}</span>
										</Show>
									</td>
									<td data-fold="act" class="act two">
										<button
											type="button"
											class="lnk"
											disabled={busy()}
											aria-label={`Resend the invitation to ${pending.email}`}
											onClick={() => act(() => props.onResend(pending))}
										>
											Resend
										</button>
										<button
											type="button"
											class="lnk danger"
											disabled={busy()}
											aria-label={`Revoke the invitation to ${pending.email}`}
											onClick={() => act(() => props.onRevoke(pending))}
										>
											Revoke
										</button>
									</td>
								</tr>
							);
						}}
					</For>
				</tbody>
			</Table>
		</section>
	);
};

const MemberTable = (props: {
	members: Paged<JsonMember>;
	roles: Roles;
	reader: string;
	onRemove: (member: JsonMember) => void;
}) => {
	const rows = useKeptRows({
		rows: props.members.rows,
		onRange: props.members.onRange,
	});
	return (
		<Table
			fold={369}
			aria-label="Members"
			aria-rowcount={(props.members.total() ?? 0) + 1}
			onLines={rows.onLines}
		>
			<thead>
				<tr aria-rowindex={1}>
					<th scope="col">Name</th>
					<th scope="col">Email</th>
					<th scope="col">
						<span class="sr-only">Actions</span>
					</th>
				</tr>
			</thead>
			<tbody ref={rows.body}>
				<Spacer height={rows.above()} columns={3} />
				<For each={rows.drawn()}>
					{(member, index) => {
						if (member === GAP) {
							return <Spacer height={rows.gap()} columns={3} />;
						}
						const you = () => member.uuid === props.reader;
						// Every member is a Leader, so an organization's one member is its last,
						// whom the API keeps.
						const removable = () =>
							props.roles.remove && !you() && (props.members.total() ?? 0) > 1;
						return (
							<tr aria-rowindex={rows.index(index()) + 2}>
								<td data-fold="l1" class="ui-table-name">
									<span class="ui-parts">
										<b>
											<Truncate text={member.name} reveal />
										</b>
										<Show when={you()}>
											{" "}
											<span class="muted sm" data-fixed>
												you
											</span>
										</Show>
									</span>
								</td>
								<td data-fold="l2" class="muted ui-table-name">
									<span class="ui-parts">
										<Truncate text={member.email} reveal />
									</span>
								</td>
								<td data-fold="act" class="act">
									<Show when={removable()}>
										<button
											type="button"
											class="lnk danger"
											aria-haspopup="dialog"
											aria-label={`Remove ${member.name} (${member.email})`}
											onClick={() => props.onRemove(member)}
										>
											Remove
										</button>
									</Show>
								</td>
							</tr>
						);
					}}
				</For>
				<Spacer height={rows.below()} columns={3} />
				<MoreRows
					columns={3}
					loading={props.members.loading()}
					onRetry={props.members.retry()}
					failed="These members"
				/>
			</tbody>
		</Table>
	);
};

const SingleSignOn = (props: { organization: JsonOrganization }) => {
	const domains = () => props.organization.sso ?? [];
	return (
		<section class="setcard" aria-labelledby="sec-sso">
			<div class="setcard-head">
				<div class="toolbar">
					<h2 class="seclabel" id="sec-sso">
						Single sign-on
					</h2>
					<span class="muted sm">
						{domains().length === 0
							? "Available on Enterprise"
							: domains().length === 1
								? "1 domain"
								: `${domains().length} domains`}
					</span>
				</div>
				<Show when={domains().length === 0}>
					<span class="spacer" />
					<a
						class="ui-button"
						data-variant="secondary"
						data-size="sm"
						href="https://calendly.com/bencher/demo"
						target="_blank"
						rel="noreferrer"
					>
						Contact us
					</a>
				</Show>
			</div>
			<Show when={domains().length}>
				<div class="setcard-body">
					<For each={domains()}>
						{(sso) => (
							<div class="toolbar">
								<Globe />
								<b class="mono">{sso.domain}</b>
								<span class="spacer" />
								<span class="muted sm">{added(sso.created)}</span>
							</div>
						)}
					</For>
				</div>
			</Show>
		</section>
	);
};

const Globe = () => (
	<svg
		class="ui-icon muted"
		viewBox="0 0 24 24"
		fill="none"
		stroke="currentColor"
		stroke-width="2"
		stroke-linecap="round"
		stroke-linejoin="round"
		aria-hidden="true"
	>
		<circle cx="12" cy="12" r="9" />
		<path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18" />
	</svg>
);
