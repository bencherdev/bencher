import Table from "@bencherdev/ui/Table";
import Truncate from "@bencherdev/ui/Truncate";
import { For, Show } from "solid-js";
import type { JsonArtifact, JsonConsoleReport } from "../../types/bencher";
import { API_PATH } from "../api";
import { formatCount } from "../plot/count";
import { useProject } from "../project";

interface Draws {
	/** The link that draws a profile on the page. */
	profileHref: (artifact: string) => string;
	onProfile: (event: MouseEvent) => void;
}

/** The report's artifacts under their heading, once the report has any. */
const ArtifactsSection = (
	props: { report: JsonConsoleReport | undefined } & Draws,
) => {
	const { slug } = useProject();
	return (
		<Show when={props.report?.artifacts?.length ? props.report : undefined}>
			{(report) => (
				<section class="dm-section" aria-label="Artifacts">
					<div class="dm-section-head">
						<h2 class="seclabel">Artifacts</h2>
						<span class="count">{formatCount(report().artifacts?.length)}</span>
					</div>
					<ArtifactsTable
						slug={slug()}
						report={report().uuid}
						artifacts={report().artifacts ?? []}
						iterations={report().counts.iterations > 1}
						profileHref={props.profileHref}
						onProfile={props.onProfile}
					/>
				</section>
			)}
		</Show>
	);
};

export default ArtifactsSection;

/** The table width, in px, at or below which each row folds into two lines. */
const FOLD = 520;

/** A report's artifacts under the Path, Kind, and Size columns, each with its download, and a profile with the link that draws it. */
const ArtifactsTable = (
	props: {
		slug: string;
		report: string;
		artifacts: readonly JsonArtifact[];
		/** Whether the report ran more than one iteration, each with its own copy of a file. */
		iterations: boolean;
	} & Draws,
) => (
	<Table fold={FOLD} aria-label="Artifacts in this report">
		<thead>
			<tr>
				<th scope="col">Path</th>
				<Show when={props.iterations}>
					<th scope="col" data-align="end" style="width:12%">
						Iteration
					</th>
				</Show>
				<th scope="col" style="width:14%">
					Kind
				</th>
				<th scope="col" data-align="end" style="width:14%">
					Size
				</th>
				<th scope="col" style="width:14%">
					<span class="sr-only">Actions</span>
				</th>
			</tr>
		</thead>
		<tbody>
			<For each={props.artifacts}>
				{(artifact) => (
					<tr>
						<td data-fold="l1">
							<span class="ui-parts" style={NAMED}>
								<Truncate text={artifact.path} tail reveal />
								<Show when={artifact.profile}>
									{" "}
									<span class="lr-tag" data-fixed>
										By Bencher
									</span>
								</Show>
							</span>
						</td>
						<Show when={props.iterations}>
							<td data-align="end" data-fold="n2">
								{artifact.profile ? (
									"Whole run"
								) : (
									<>
										<span class="ui-fold-label">Iteration </span>
										{artifact.iteration + 1}
									</>
								)}
							</td>
						</Show>
						<td data-fold="l2">{artifact.kind}</td>
						<td data-align="end" data-fold="n1">
							{formatSize(artifact.size)}
						</td>
						<td class="act two" data-fold="act">
							<Show when={!artifact.evicted} fallback="evicted">
								<Show when={artifact.kind === "pprof"}>
									<a
										class="lnk"
										href={props.profileHref(artifact.uuid)}
										aria-label={
											props.iterations && !artifact.profile
												? `View ${artifact.path}, iteration ${artifact.iteration + 1}`
												: `View ${artifact.path}`
										}
										onClick={(event) => props.onProfile(event)}
										noScroll
									>
										View
									</a>
								</Show>
								<a
									class="lnk"
									href={`${API_PATH}/v0/projects/${props.slug}/reports/${props.report}/artifacts/${artifact.uuid}`}
									download
									aria-label={`Download ${artifact.path}`}
								>
									Download
								</a>
							</Show>
						</td>
					</tr>
				)}
			</For>
		</tbody>
	</Table>
);

/** A path, and beside it who left the file, where that is not the job. */
const NAMED = { "align-items": "center" } as const;

const UNITS = ["KB", "MB", "GB", "TB"] as const;

/** Bytes in decimal units, as the plan limits count them. */
const formatSize = (bytes: number): string => {
	if (bytes < 1_000) {
		return `${bytes} B`;
	}
	let size = bytes / 1_000;
	let unit = 0;
	while (size >= 1_000 && unit < UNITS.length - 1) {
		size /= 1_000;
		unit += 1;
	}
	return `${size.toFixed(1)} ${UNITS[unit]}`;
};
