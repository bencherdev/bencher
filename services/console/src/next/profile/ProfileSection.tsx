import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Truncate from "@bencherdev/ui/Truncate";
import {
	Match,
	Show,
	Switch,
	createEffect,
	createMemo,
	createSignal,
	on,
	onCleanup,
} from "solid-js";
import type { JsonBaseProfile, MissingBaseReason } from "../../types/bencher";
import Dot from "../dot";
import { reportPath } from "../paths";
import { useProject } from "../project";
import { shortHash } from "../reports/format";
import type { View } from "./changes";
import type { Opened } from "./open";
import ProfileGraph from "./ProfileGraph";
import {
	type Missing,
	missingOf,
	openStored,
	type StoredProfile,
} from "./stored";
import { WHOLE_RUN } from "./view";

interface ProfileSectionProps {
	/** The fragment that links to it. */
	id: string;
	ref?: (section: HTMLElement) => void;
	/** The profile to draw; undefined for one that a link names and nothing holds. */
	profile: StoredProfile | undefined;
	/** Whether its job ran more than one iteration, each with its own copy of a file. */
	iterations?: boolean | undefined;
	/** The profile to compare it with. */
	base?: JsonBaseProfile | undefined;
	/** Why it has no base, where one was looked for. */
	missingBase?: `${MissingBaseReason}` | undefined;
	/** The zoomed frame's path; undefined for the whole profile. */
	zoom: string | undefined;
	onZoomChange: (zoom: string | undefined) => void;
	view: View;
	onViewChange: (view: View) => void;
}

/** A stored profile as a flame graph, against its base where it has one. */
const ProfileSection = (props: ProfileSectionProps) => {
	const { api, slug } = useProject();
	let section!: HTMLElement;
	// A poll of the page answers with new objects for the same files.
	const files = createMemo(
		() => `${props.profile?.artifact.uuid} ${props.base?.artifact.uuid}`,
	);
	/** The files whose reader came near, which the next ones wait for again. */
	const [near, setNear] = createSignal("");
	createEffect(() => {
		// The files load once the reader comes near, since most read the lines alone.
		const watched = files();
		const watcher = new IntersectionObserver(
			(entries) => {
				if (entries.some((entry) => entry.isIntersecting)) {
					setNear(watched);
					watcher.disconnect();
				}
			},
			{ rootMargin: NEAR },
		);
		watcher.observe(section);
		onCleanup(() => watcher.disconnect());
	});

	const [opened, setOpened] = createSignal<Opened>();
	const [failure, setFailure] = createSignal<Missing>();
	const [tries, setTries] = createSignal(0);
	const missing = () =>
		!props.profile
			? "gone"
			: props.profile.artifact.evicted
				? "evicted"
				: failure();
	const isRefused = () => {
		const read = opened();
		return read !== undefined && "refusal" in read;
	};
	/** Whether there is or may still be a graph, which alone has a base. */
	const isDrawn = () =>
		!isRefused() && (missing() === undefined || missing() === "network");
	createEffect(
		on([files, near, tries], ([files, near]) => {
			setOpened();
			setFailure();
			const { profile } = props;
			if (near !== files || !profile || profile.artifact.evicted) {
				return;
			}
			const left = new AbortController();
			onCleanup(() => left.abort());
			openStored(api, slug(), profile, props.base, left.signal).then(
				setOpened,
				(error) => left.signal.aborted || setFailure(missingOf(error)),
			);
		}),
	);

	return (
		<section
			ref={(element) => {
				section = element;
				props.ref?.(element);
			}}
			id={props.id}
			tabindex="-1"
			class="dm-section"
			aria-label="Profile"
		>
			<div class="dm-section-head">
				<Show
					when={!props.profile?.artifact.profile && props.profile?.artifact}
					fallback={
						<h2 class="seclabel">{props.profile ? WHOLE_RUN : "Profile"}</h2>
					}
				>
					{(file) => (
						<h2 class="seclabel ui-parts" style={AS_TYPED}>
							<Truncate text={file().path} tail reveal />
							<Show when={props.iterations}>
								<Dot />
								<span data-fixed>iteration {file().iteration + 1}</span>
							</Show>
						</h2>
					)}
				</Show>
				<Show
					when={isDrawn() && props.base}
					fallback={
						<Show when={isDrawn() && props.missingBase}>
							{(reason) => <span style={QUIET}>{NO_BASE[reason()]}</span>}
						</Show>
					}
				>
					{(base) => <Base slug={slug()} base={base()} />}
				</Show>
			</div>
			<Switch>
				<Match when={missing() === "network"}>
					<Banner status="error" role="alert" class="load-error">
						<span class="grow">{MISSING.network}</span>
						<Button size="sm" onClick={() => setTries(tries() + 1)}>
							Retry
						</Button>
					</Banner>
				</Match>
				<Match when={missing()}>
					<p class="dm-none" role="status">
						{MISSING[missing() ?? "network"]}
					</p>
				</Match>
				<Match when={true}>
					<ProfileGraph
						opened={opened()}
						compared={props.base !== undefined}
						zoom={props.zoom}
						onZoomChange={props.onZoomChange}
						view={props.view}
						onViewChange={props.onViewChange}
					/>
				</Match>
			</Switch>
		</section>
	);
};

export default ProfileSection;

/** How far below the screen the files start to load. */
const NEAR = "600px";

const NO_BASE: Readonly<Record<`${MissingBaseReason}`, string>> = {
	none_at_start_point: "No profile at or before the start point",
	none_before: "No earlier profile on this branch",
	evicted: "The base was evicted",
	other: "No base",
};

const MISSING: Readonly<Record<Missing, string>> = {
	evicted: "This profile was evicted",
	forbidden: "You do not have permission to read this profile",
	gone: "This profile is gone",
	network: "This profile did not load",
};

/** What the profile is compared with, linked to its report. */
const Base = (props: { slug: string; base: JsonBaseProfile }) => {
	const version = () => props.base.branch.head.version;
	return (
		<span class="ui-parts" style={QUIET}>
			<span data-fixed>Against</span>
			<a class="lnk" href={reportPath(props.slug, props.base.report)}>
				<span class="ui-parts">
					<Truncate text={props.base.branch.name} tail />
					<Show when={version()}>
						{(version) => (
							<>
								<Dot />
								<span data-fixed>v{version().number}</span>
								<Show when={shortHash(version().hash)}>
									{(hash) => (
										<>
											<Dot />
											<span data-fixed>{hash()}</span>
										</>
									)}
								</Show>
							</>
						)}
					</Show>
				</span>
			</a>
		</span>
	);
};

const AS_TYPED = {
	"min-width": "0",
	"letter-spacing": "normal",
	"text-transform": "none",
} as const;
const QUIET = {
	"align-items": "center",
	color: "var(--color-text-muted)",
	// A link's.
	"font-size": "12.5px",
	"min-width": "0",
} as const;
