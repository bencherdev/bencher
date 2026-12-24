import Banner from "@bencherdev/ui/Banner";
import Button from "@bencherdev/ui/Button";
import Truncate from "@bencherdev/ui/Truncate";
import {
	Index,
	Match,
	Show,
	Switch,
	createEffect,
	createMemo,
	createSignal,
	on,
	onCleanup,
} from "solid-js";
import type { JsonVersion } from "../../types/bencher";
import Dot from "../dot";
import { reportPath } from "../paths";
import { useProject } from "../project";
import { shortHash } from "../reports/format";
import type { View } from "./changes";
import type { Opened } from "./open";
import ProfileGraph, { type ProfileNames } from "./ProfileGraph";
import { type CommandNames, failedText, refusalText } from "./readout";
import {
	BaseNotLoaded,
	type Missing,
	missingOf,
	openStored,
	type StoredProfile,
} from "./stored";
import { WHOLE_RUN } from "./view";

export interface ProfileSectionProps {
	/** The fragment that links to it. */
	id: string;
	ref?: (section: HTMLElement) => void;
	/** The profile to draw; undefined for one that a link names and nothing holds. */
	profile: StoredProfile | undefined;
	/** Whether its job ran more than one iteration, each with its own copy of a file. */
	iterations?: boolean | undefined;
	/** The profile to compare it with. */
	base?: StoredProfile | undefined;
	/** Whether the base is drawn alone where the profile never will be. */
	baseAlone?: boolean | undefined;
	/** What stands beside the heading, given whether there is or may still be a graph. */
	sides: (isDrawn: boolean) => readonly Side[];
	/** What the section calls the profile and its base, to say why one is not drawn. */
	names?: ProfileNames | undefined;
	/** What it calls their commands, to say that one failed. */
	commands?: CommandNames | undefined;
	/** The zoomed frame's path; undefined for the whole profile. */
	zoom: string | undefined;
	onZoomChange: (zoom: string | undefined) => void;
	view: View;
	onViewChange: (view: View) => void;
}

/** A profile named and linked to its report, or in words why there is none. */
export type Side =
	| string
	| {
			label: string;
			report: string;
			branch?: string | undefined;
			version: JsonVersion | undefined;
	  };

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
	const [baseFailed, setBaseFailed] = createSignal(false);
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
	const isDrawn = () =>
		!isRefused() && (missing() === undefined || missing() === "network");
	/** Which profiled commands failed. A file that the job wrote may say anything, so it says nothing here. */
	const failed = () => {
		const read = opened();
		return props.profile?.artifact.profile && read
			? failedText(read, props.commands)
			: undefined;
	};
	createEffect(
		on([files, near, tries], ([files, near]) => {
			setOpened();
			setFailure();
			const { profile, base, baseAlone = false } = props;
			if (near !== files || !profile || profile.artifact.evicted) {
				return;
			}
			const left = new AbortController();
			onCleanup(() => left.abort());
			openStored(api, slug(), { profile, base, baseAlone }, left.signal).then(
				setOpened,
				(error) => {
					if (!left.signal.aborted) {
						setBaseFailed(error instanceof BaseNotLoaded);
						setFailure(missingOf(error));
					}
				},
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
				<div style={SIDES}>
					<Index each={props.sides(isDrawn())}>
						{(side) => <Beside slug={slug()} side={side()} />}
					</Index>
				</div>
			</div>
			<Switch>
				<Match when={missing() === "network"}>
					<Banner status="error" role="alert" class="load-error">
						<span class="grow">
							{missingText(
								"network",
								baseFailed() ? props.names?.base : props.names?.profile,
							)}
						</span>
						<Button size="sm" onClick={() => setTries(tries() + 1)}>
							Retry
						</Button>
					</Banner>
				</Match>
				<Match when={missing()}>
					<p class="dm-none" role="status">
						{missingText(missing() ?? "network", props.names?.profile)}
					</p>
				</Match>
				<Match when={true}>
					<Show when={failed()}>
						{(text) => (
							<Banner status="warning" role="status" class="load-error">
								<span class="grow">{text()}</span>
							</Banner>
						)}
					</Show>
					<ProfileGraph
						opened={opened()}
						compared={props.base !== undefined}
						zoom={props.zoom}
						onZoomChange={props.onZoomChange}
						view={props.view}
						onViewChange={props.onViewChange}
						names={props.names}
					/>
				</Match>
			</Switch>
		</section>
	);
};

export default ProfileSection;

/** How far below the screen the files start to load. */
const NEAR = "600px";

const missingText = (missing: Missing, name = "This profile") =>
	missing === "forbidden"
		? "You do not have permission to read this profile"
		: refusalText(missing === "network" ? "failed" : missing, name);

const Beside = (props: { slug: string; side: Side }) => {
	const linked = () =>
		typeof props.side === "string" ? undefined : props.side;
	return (
		<Show
			when={linked()}
			fallback={<span style={QUIET}>{props.side as string}</span>}
		>
			{(side) => (
				<span class="ui-parts" style={QUIET}>
					<span data-fixed>{side().label}</span>
					<a class="lnk" href={reportPath(props.slug, side().report)}>
						<span class="ui-parts">
							<Show when={side().branch}>
								{(branch) => (
									<>
										<Truncate text={branch()} tail />
										<Show when={side().version}>
											<Dot />
										</Show>
									</>
								)}
							</Show>
							<Show when={side().version}>
								{(version) => (
									<>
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
			)}
		</Show>
	);
};

const AS_TYPED = {
	"min-width": "0",
	"letter-spacing": "normal",
	"text-transform": "none",
} as const;
/** Together under the heading where they do not fit beside it. */
const SIDES = {
	display: "flex",
	"flex-wrap": "wrap",
	"align-items": "center",
	gap: "0 var(--spacing-3)",
	"min-width": "0",
} as const;
const QUIET = {
	"align-items": "center",
	color: "var(--color-text-muted)",
	// A link's.
	"font-size": "12.5px",
	"min-width": "0",
} as const;
