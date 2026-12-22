import { LIMITS } from "./limits";
import type { Opened } from "./open";

/** What the worker is asked to read. */
export interface Request {
	profile: Blob;
	base: Blob | undefined;
}

/**
 * Reads a gzipped pprof, and the base to compare it with, in a worker of its
 * own, which is stopped once it answers, once `signal` aborts, or once it has
 * run for `ms`. It rejects only for `signal`.
 */
export const readProfile = (
	request: Request,
	signal?: AbortSignal,
	ms: number = LIMITS.ms,
): Promise<Opened> =>
	new Promise((resolve, reject) => {
		if (signal?.aborted) {
			reject(signal.reason);
			return;
		}
		const worker = new Worker(new URL("./worker.ts", import.meta.url), {
			type: "module",
		});
		let timer: ReturnType<typeof setTimeout> | undefined;
		const abort = () => {
			stop();
			reject(signal?.reason);
		};
		const stop = () => {
			clearTimeout(timer);
			signal?.removeEventListener("abort", abort);
			worker.terminate();
		};
		const settle = (opened: Opened) => {
			stop();
			resolve(opened);
		};
		signal?.addEventListener("abort", abort);
		worker.onerror = (event) => {
			event.preventDefault();
			settle({ refusal: "failed" });
		};
		worker.onmessageerror = () => settle({ refusal: "failed" });
		worker.onmessage = ({ data }: MessageEvent<"ready" | Opened>) => {
			if (data !== "ready") {
				settle(data);
				return;
			}
			// Loading the code is not the file's fault, so only the read is timed.
			timer = setTimeout(() => settle({ refusal: "too-slow" }), ms);
			worker.postMessage(request);
		};
	});
