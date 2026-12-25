import { useQueryClient } from "@tanstack/solid-query";
import { createSignal, getOwner, onCleanup } from "solid-js";
import { useProject } from "../project";
import type { Column } from "../query/column";
import { SearchMenu, choicesOf } from "./Box";
import { exactFirst, metricNames, settleFocus } from "./edit";
import type { Host, Session } from "./formula/session";
import { matchedVariants } from "./parameters";
import { perfQuery, variantsQuery } from "./queries";

type Editor = typeof import("./formula/editor");

let loading: Promise<Editor> | undefined;
const load = () => {
	loading ??= import("./formula/editor").catch((error: unknown) => {
		loading = undefined;
		throw error;
	});
	return loading;
};

/**
 * What the editor takes of Explore's own code. Imported there, each would move
 * to a file of its own, which every other page that has it would load as well.
 */
const shared = {
	SearchMenu,
	choicesOf,
	exactFirst,
	matchedVariants,
	metricNames,
	perfQuery,
	settleFocus,
	variantsQuery,
};
export type Shared = typeof shared;

export type FormulaEditor = ReturnType<typeof useFormulaEditor>;

/** The formula being edited, if one is. Its code, with the parser, loads once one opens. */
export const useFormulaEditor = ({
	onAsk,
	onMissing,
	...host
}: Omit<Host, "onClose"> & {
	/** A formula was asked for, and may take a moment to open. */
	onAsk: () => void;
	/** The code, or the project's measures, did not load. */
	onMissing: () => void;
}) => {
	const context = {
		owner: getOwner(),
		client: useQueryClient(),
		project: useProject(),
		shared,
	};
	const [session, setSession] = createSignal<Session>();
	const [Row, setRow] = createSignal<Editor["Row"]>();
	/** What the reader typed for a new formula that did not open. */
	let kept = "";
	/** The formula on its way, with the text of a new one. */
	let opening: { text: string } | undefined;
	/** The formula on its way opens no more. */
	const giveUp = () => {
		kept = opening?.text || kept;
		opening = undefined;
	};
	const drop = () => {
		giveUp();
		const open = session();
		setSession(undefined);
		open?.dispose();
	};
	onCleanup(drop);
	return {
		session,
		/** What draws it. */
		Row,
		/** Closes it without a trace of what the plot does not have. */
		drop,
		/** Opens the formula of a column, or a new one of `text`, once the open one is done. */
		open: async (column?: Column, text = "") => {
			if (session()?.finish() === false) {
				kept = text || kept;
				return;
			}
			giveUp();
			const mine = { text };
			opening = mine;
			onAsk();
			try {
				const editor = await load();
				const next = await editor.openSession(
					{ ...host, onClose: () => setSession(undefined) },
					context,
					{ column, text },
				);
				if (opening !== mine) {
					next?.dispose();
				} else if (next) {
					opening = undefined;
					setRow(() => editor.Row);
					setSession(next);
				} else {
					giveUp();
				}
			} catch {
				if (opening === mine) {
					giveUp();
					onMissing();
				}
			}
		},
		/** Closes the open one by Done, or by `undo`, and gives the focus back to its value, or to the control that adds one. */
		leave: (undo = false) => {
			const open = session();
			if (!open) {
				return;
			}
			const at = open.at();
			if (undo) {
				open.revert();
			}
			if (undo || open.finish()) {
				const box = document.querySelector('.ex-qp [aria-label="Measures"]');
				(
					box?.querySelector<HTMLElement>(`.ex-rbtn[data-at="${at}"]`) ??
					box?.querySelector<HTMLElement>(".ex-add")
				)?.focus();
			}
		},
		/** The text that waited, which the add menu opens with once. */
		takeKept: () => {
			const text = kept;
			kept = "";
			return text;
		},
	};
};
