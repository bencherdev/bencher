import Button from "@bencherdev/ui/Button";
import Dialog from "@bencherdev/ui/Dialog";
import Icon from "@bencherdev/ui/Icon";
import Truncate from "@bencherdev/ui/Truncate";
import { useQueryClient } from "@tanstack/solid-query";
import { For, Show, createSignal } from "solid-js";
import type { JsonLinkedAccount, SignInProvider } from "../../types/bencher";
import { useAccount } from "./context";
import { failureOf, linkedAccountsQuery } from "./profile";

const NAMES: Record<`${SignInProvider}`, string> = {
	github: "GitHub",
	google: "Google",
};

/**
 * The provider accounts linked to the reader, each unlinked after a
 * confirmation. With none, it draws nothing.
 */
const LinkedAccounts = (props: {
	accounts: readonly JsonLinkedAccount[];
	/** Moves focus off a button about to go. */
	holdFocus: () => void;
}) => {
	const { api } = useAccount();
	const client = useQueryClient();
	const [target, setTarget] = createSignal<JsonLinkedAccount>();
	const [busy, setBusy] = createSignal(false);
	const [failure, setFailure] = createSignal<string>();

	const unlink = async ({ provider }: JsonLinkedAccount) => {
		const key = linkedAccountsQuery(api).queryKey;
		setTarget(undefined);
		setFailure(undefined);
		setBusy(true);
		props.holdFocus();
		try {
			await api.send("DELETE", `/v0/auth/providers/${provider}`);
			// A read in flight would land over the change.
			await client.cancelQueries({ queryKey: key });
			client.setQueryData<JsonLinkedAccount[]>(key, (linked) =>
				linked?.filter((account) => account.provider !== provider),
			);
		} catch (error) {
			setFailure(failureOf(error, `Bencher did not unlink ${NAMES[provider]}`));
		} finally {
			setBusy(false);
		}
	};

	return (
		<>
			<Show when={props.accounts.length > 0}>
				<section class="setcard" aria-labelledby="sec-linked">
					<div class="setcard-head">
						<h2 class="seclabel" id="sec-linked">
							Linked accounts
						</h2>
					</div>
					<dl class="formrows">
						<For each={props.accounts}>
							{(account) => (
								<div class="formrow">
									<dt class="fl">
										<span>{NAMES[account.provider]}</span>
									</dt>
									<dd class="fvalue">
										<Truncate text={account.handle} reveal />
										<span class="spacer" />
										<Button
											aria-haspopup="dialog"
											aria-label={`Unlink ${NAMES[account.provider]}`}
											disabled={busy()}
											onClick={() => setTarget(account)}
										>
											Unlink
										</Button>
									</dd>
								</div>
							)}
						</For>
					</dl>
					<Show when={failure()}>
						{(message) => (
							<div class="setcard-foot">
								<p class="ferror" role="alert">
									<span>{message()}</span>
								</p>
							</div>
						)}
					</Show>
				</section>
			</Show>
			<Show when={target()} keyed>
				{(account) => (
					<Dialog
						role="alertdialog"
						aria-labelledby="ul-title"
						onDismiss={() => setTarget(undefined)}
					>
						<div class="ui-dialog-head">
							<h2 id="ul-title">
								Unlink {NAMES[account.provider]} account {account.handle}?
							</h2>
							<Button
								variant="ghost"
								iconOnly
								aria-label="Close"
								onClick={() => setTarget(undefined)}
							>
								<Icon name="close" />
							</Button>
						</div>
						<div class="ui-dialog-foot">
							<Button onClick={() => setTarget(undefined)}>Cancel</Button>
							<Button variant="destructive" onClick={() => unlink(account)}>
								Unlink
							</Button>
						</div>
					</Dialog>
				)}
			</Show>
		</>
	);
};

export default LinkedAccounts;
