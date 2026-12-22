/** What decides how far a result may move before it alerts. */
export interface BoundaryPlace {
	/** The adapter that reads the results, as `bencher run --adapter` or the API spells it. */
	adapter: string;
	/** The measure's slug. */
	measure: string;
	/** Whether the results come from a Bare Metal runner; a shared one and an unknown one do not. */
	bareMetal?: boolean | undefined;
}

// Iai and Gungraun count instructions under Valgrind.
const COUNTED = /^rust_(?:iai|gungraun)/;

/**
 * The boundary of the `percentage` test that a snippet or a docs sample
 * recommends. A file's size and an instruction count are the same on every
 * machine. Any other result moves with the machine: little on Bare Metal, and
 * far more on a shared CI runner or a developer's own computer.
 */
export const recommendedBoundary = ({
	adapter,
	measure,
	bareMetal = false,
}: BoundaryPlace): "0.05" | "0.20" =>
	bareMetal || isExact({ adapter, measure }) ? "0.05" : "0.20";

/** Whether a measure's results do not depend on the machine. */
export const isExact = ({
	adapter,
	measure,
}: Pick<BoundaryPlace, "adapter" | "measure">): boolean =>
	COUNTED.test(adapter) || measure === "file-size";
