import { QueryClientContext } from "@tanstack/solid-query";
import { useContext } from "solid-js";
import { AccountContext } from "../account/context";
import { ProjectContext } from "../project";
import { userQuery } from "../queries";
import { useQueryResult } from "../query";
import FeedbackDialog, { type FeedbackDialogProps } from "./FeedbackDialog";

/** The console's Feedback dialog, which offers the reader's email from their account. */
const AccountFeedback = (props: Omit<FeedbackDialogProps, "email">) => {
	// The browser keeps no email for the reader, so the dialog asks for their account.
	const client = useContext(QueryClientContext);
	const api =
		useContext(AccountContext)?.api ?? useContext(ProjectContext)?.api;
	const reader = props.about.reader;
	const account =
		client && api && reader
			? useQueryResult(() => userQuery(api, reader))
			: undefined;
	return (
		<FeedbackDialog
			about={props.about}
			email={() => account?.().data?.email}
			onClose={props.onClose}
		/>
	);
};

export default AccountFeedback;
