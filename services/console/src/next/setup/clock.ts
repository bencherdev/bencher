import { createSignal, onCleanup } from "solid-js";

const SECOND = 1_000;

/**
 * The server's time, from its answer on, so a wrong clock of the browser shows
 * no wrong age. Once a read failed, nobody knows what came since, so it stays
 * as the last answer had it.
 */
export const createServerClock = (
	/** The time in the answer, and when the browser got it. */
	answer: () => { now: string; at: number },
	isBehind: () => boolean,
) => {
	const [tick, setTick] = createSignal(Date.now());
	const clock = setInterval(() => setTick(Date.now()), SECOND);
	onCleanup(() => clearInterval(clock));
	return () => {
		const { now, at } = answer();
		return Date.parse(now) + (isBehind() ? 0 : Math.max(0, tick() - at));
	};
};
