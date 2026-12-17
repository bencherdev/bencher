import Table from "@bencherdev/ui/Table";
import { For, Show } from "solid-js";
import type { JsonArtifact, JsonConsoleReport } from "../../types/bencher";
import { API_PATH } from "../api";
import { formatCount } from "../plot/count";
import { useProject } from "../project";

/** The report's artifacts under their heading, once the report has any. */
const ArtifactsSection = (props: { report: JsonConsoleReport | undefined }) => {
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
					/>
				</section>
			)}
		</Show>
	);
};

export default ArtifactsSection;

/** A report's artifacts under the Path, Kind, and Size columns, each with its download. */
const ArtifactsTable = (props: {
	slug: string;
	report: string;
	artifacts: readonly JsonArtifact[];
	/** Whether the report ran more than one iteration, each with its own copy of a file. */
	iterations: boolean;
}) => (
	<Table aria-label="Artifacts in this report">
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
				<th scope="col" data-align="end" style="width:14%">
					<span class="sr-only">Download</span>
				</th>
			</tr>
		</thead>
		<tbody>
			<For each={props.artifacts}>
				{(artifact) => (
					<tr>
						<td>{artifact.path}</td>
						<Show when={props.iterations}>
							<td data-align="end">{artifact.iteration + 1}</td>
						</Show>
						<td>{artifact.kind}</td>
						<td data-align="end">{formatSize(artifact.size)}</td>
						<td data-align="end">
							<Show when={!artifact.evicted} fallback="evicted">
								<a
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
