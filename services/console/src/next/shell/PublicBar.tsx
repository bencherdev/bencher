import Button from "@bencherdev/ui/Button";
import ButtonLink from "@bencherdev/ui/ButtonLink";
import Icon from "@bencherdev/ui/Icon";
import ThemeToggle from "@bencherdev/ui/ThemeToggle";
import { For, Show, createSignal } from "solid-js";
import type FeedbackDialog from "../feedback/FeedbackDialog";
import { THEME_KEY } from "../theme";
import { SITE, type Site } from "./site";

const GITHUB = "https://github.com/bencherdev/bencher";

export interface PublicBarProps {
	/** The site link of the page on screen. */
	current?: Site | undefined;
	/** The docs in the page's language, where the page is not in English. */
	docs?: string | undefined;
	/** Sign in, which a page that a reader should come back to carries in its link. */
	signIn?: string | undefined;
}

/**
 * The console's bar for every public page: the site links, GitHub, and the
 * theme toggle, then Sign in and Sign up, or Feedback and the avatar. The
 * page's head marks a stored reader before the first paint, and `pu-in` and
 * `pu-out` show what is theirs. On a phone, the site links, GitHub, and the
 * theme toggle fold into the menu.
 *
 * It reaches none of the modules the console's own pages draw their bar with,
 * so it never splits them out of the console's first load: its avatar is a
 * link to the console, and its Feedback opens the dialog with no console
 * context.
 */
const PublicBar = (props: PublicBarProps) => (
	<header class="shell">
		<div class="bar">
			<a class="brand" href="/" aria-label="Bencher, home">
				<img src="/wordmark-dark.svg" alt="" />
				<img src="/wordmark-light.svg" alt="" />
			</a>
			<nav class="sitelinks" aria-label="Site">
				<SiteLinks current={props.current} docs={props.docs} />
			</nav>
			<span class="spacer" />
			<a
				class="ghostico"
				href={GITHUB}
				target="_blank"
				rel="noreferrer"
				aria-label="GitHub"
			>
				<Icon name="github" />
			</a>
			<ThemeToggle storageKey={THEME_KEY} class="sitetheme" />
			<Feedback />
			<Button
				variant="ghost"
				iconOnly
				class="tools-menu"
				popovertarget="site-menu"
				aria-label="Menu"
			>
				<Icon name="menu" />
			</Button>
			<div id="site-menu" class="ui-menu sitemenu" popover="auto">
				<SiteLinks current={props.current} docs={props.docs} item />
				<a class="ui-menu-item" href={GITHUB} target="_blank" rel="noreferrer">
					<Icon name="github" />
					GitHub
					<span class="end">
						<svg
							class="ui-icon"
							viewBox="0 0 24 24"
							fill="none"
							stroke="currentColor"
							stroke-width="2"
							stroke-linecap="round"
							stroke-linejoin="round"
							aria-hidden="true"
						>
							<path d="M7 17L17 7M8 7h9v9" />
						</svg>
					</span>
				</a>
				<hr class="ui-menu-sep" />
				<div class="sitemenu-theme">
					Theme
					<ThemeToggle storageKey={THEME_KEY} />
				</div>
			</div>
			<span class="signbtns pu-out">
				<ButtonLink href={props.signIn ?? "/auth/login"}>Sign in</ButtonLink>
				<ButtonLink variant="muted" href="/auth/signup">
					Sign up
				</ButtonLink>
			</span>
			<a class="avatar pu-in" href="/console">
				<span class="sr-only">Account</span>
			</a>
		</div>
	</header>
);

export default PublicBar;

const SiteLinks = (props: {
	current: Site | undefined;
	docs: string | undefined;
	item?: boolean;
}) => (
	<For each={SITE}>
		{({ site, label, href }) => (
			<a
				class={props.item ? "ui-menu-item" : undefined}
				href={(site === "docs" && props.docs) || href}
				aria-current={site === props.current ? "page" : undefined}
			>
				{label}
			</a>
		)}
	</For>
);

type Dialog = typeof FeedbackDialog;

/** The Feedback control; the dialog's code loads on first intent. */
const Feedback = () => {
	let loading: Promise<Dialog> | undefined;
	const [view, setView] = createSignal<Dialog>();
	const [open, setOpen] = createSignal(false);
	const load = () => {
		loading ??= import("../feedback/FeedbackDialog").then(
			({ default: view }) => view,
			(error: unknown) => {
				loading = undefined;
				throw error;
			},
		);
		return loading;
	};
	const preload = () => {
		load().catch(() => {});
	};
	// A build with no Sentry DSN, as a self-hosted install is, has nowhere to send feedback.
	return (
		<Show when={import.meta.env.PUBLIC_SENTRY_DSN}>
			<button
				type="button"
				class="fbbtn pu-in"
				aria-haspopup="dialog"
				aria-expanded={open()}
				aria-label="Feedback"
				onPointerEnter={preload}
				onFocus={preload}
				onClick={() =>
					load()
						.then((dialog) => {
							setView(() => dialog);
							setOpen(true);
						})
						.catch(() => {})
				}
			>
				<Icon name="feedback" />
				<span class="fb-label">Feedback</span>
			</button>
			<Show when={open() && view()}>
				{(view) => {
					const Dialog = view();
					return <Dialog about={{}} onClose={() => setOpen(false)} />;
				}}
			</Show>
		</Show>
	);
};
