import type { JsonSession } from "../../../types/bencher";
import { signInAgain } from "../../fresh/dialog";
import { deleteCache } from "../../idb";
import { forgetReader } from "../../memory";
import { readReader } from "../../reader";
import { endSession } from "../../session";
import { ask } from "../request";
import type { PageEffects } from "./effects";
import SetupPage from "./SetupPage";

const forget = () => {
	if (readReader(localStorage)) {
		forgetReader(localStorage);
		deleteCache();
	}
};

const EFFECTS: PageEffects = {
	session: async () => {
		const answer = await ask<JsonSession>("GET", "/v0/auth/session");
		if (answer.ok) {
			return answer.data;
		}
		if (answer.refused.status !== 401) {
			throw answer.refused;
		}
		forget();
		return undefined;
	},
	signOut: async () => {
		await endSession();
		forget();
	},
	signInAgain,
};

/** The CLI's code page for a setup, whose steps stand beside the command with the code. */
const CodePage = (props: { uuid: string; code: string | undefined }) => (
	<SetupPage uuid={props.uuid} code={props.code} effects={EFFECTS} />
);

export default CodePage;
