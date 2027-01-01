import Button from "@bencherdev/ui/Button";
import { useQueryClient } from "@tanstack/solid-query";
import { Match, Show, Switch, createSignal } from "solid-js";
import type { JsonProjectKeyCreated } from "../../types/bencher";
import { useProject } from "../project";
import Block from "./Block";
import { failureOf } from "./failure";
import KeyBox from "./KeyBox";
import { type Server, installCommand } from "./prompt";
import { SAMPLE, exportLine, runCommand } from "./setup";
import { SAMPLE_V0, runCommandV0 } from "./setupV0";

const KEY_NAME = "bencher run";
// Ninety days, as Settings makes a key unless told otherwise.
const KEY_TTL = 90 * 24 * 60 * 60;

/**
 * A project's first report from a results file, for a server that has no setup
 * from a repository, and for a project on BMF version 0, whose thresholds
 * differ.
 */
const FirstRun = (props: {
	version: number;
	server: Server;
	manage: boolean;
}) => {
	const { api, slug, host } = useProject();
	const client = useQueryClient();
	// The secret lives here only, never in the cache: it shows once.
	const [created, setCreated] = createSignal<JsonProjectKeyCreated>();
	const [creating, setCreating] = createSignal(false);
	const [failure, setFailure] = createSignal("");
	const create = async () => {
		setCreating(true);
		setFailure("");
		try {
			const { data } = await api.send<JsonProjectKeyCreated>(
				"POST",
				`/v0/projects/${encodeURIComponent(slug())}/keys`,
				{ name: KEY_NAME, ttl: KEY_TTL },
			);
			// Settings' keys list asks again when it next shows.
			void client.invalidateQueries({ queryKey: ["console", "keys", slug()] });
			setCreated(data);
		} catch (error) {
			setFailure(failureOf(error, "Bencher did not make the key"));
		} finally {
			setCreating(false);
		}
	};
	const isV0 = () => props.version === 0;
	return (
		<>
			<Block
				number={1}
				title="Install the CLI"
				text={installCommand(props.server)}
			/>
			<Switch>
				<Match when={created()}>
					{(key) => (
						<>
							<KeyBox number={2} value={key().key} />
							<Block title="Export line" text={exportLine(key().key)} />
						</>
					)}
				</Match>
				<Match when={props.manage}>
					<div class="su-line">
						<span>2 · Key</span>
						<span class="spacer" />
						<Button variant="primary" disabled={creating()} onClick={create}>
							Create key
						</Button>
					</div>
					<Show when={failure()}>
						<p class="ferror" role="alert">
							{failure()}
						</p>
					</Show>
				</Match>
				<Match when={!props.manage}>
					<div class="su-line">
						<span>2 · Key</span>
						<span class="muted">From a Maintainer</span>
					</div>
				</Match>
			</Switch>
			<Block
				number={3}
				title="results.json"
				text={isV0() ? SAMPLE_V0 : SAMPLE}
			/>
			<Block
				number={4}
				title="First run"
				text={isV0() ? runCommandV0(slug(), host) : runCommand(slug(), host)}
			/>
			<div class="pu-docs">
				<span class="muted">Docs:</span>
				<a href="/docs/reference/bencher-metric-format/">BMF format</a>
				<a href="/docs/concepts/bencher-run/">bencher run</a>
				<a href="/docs/concepts/thresholds/">Thresholds</a>
				<a href="/docs/guides/track-benchmarks/">Track benchmarks in CI</a>
			</div>
		</>
	);
};

export default FirstRun;
