import type {
	JsonOAuthAuthorization,
	JsonSession,
} from "../../../types/bencher";
import { type PageEffects, setupEffects } from "./effects";
import Setup from "./Setup";

/** A setup's page over the real API, for the consent page and for the CLI's code page. */
const SetupPage = (props: {
	uuid: string;
	effects: PageEffects;
	/** What the page that holds this has read, unless it could not say who the reader is. */
	first?: [JsonOAuthAuthorization, JsonSession | undefined] | undefined;
	code?: string | undefined;
}) => (
	<Setup
		uuid={props.uuid}
		effects={setupEffects(props.uuid, props.effects)}
		{...(props.first ? { first: props.first } : {})}
		code={props.code}
		// The page's server names its API here, unless it is Bencher Cloud's.
		host={document.getElementById("auth")?.dataset.host}
	/>
);

export default SetupPage;
