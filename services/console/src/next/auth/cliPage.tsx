import { lazy } from "solid-js";
import { render } from "solid-js/web";
import {
	REQUEST_PARAM,
	requestUuid,
} from "../../components/auth/authorize/path";
import { keepOutOfReports } from "../../util/scrub";
import { takeAuthReturn } from "../astro/authReturn";
import { handOff } from "../handoff";
import CliCode from "./CliCode";
import Frame from "./Frame";

/**
 * In place of a setup's code page whose script did not load: the code alone, or
 * the approval page, which makes another one.
 */
const PlainCode = (props: { uuid: string; code: string | undefined }) => (
	<CliCode
		code={props.code}
		malformed={() =>
			location.replace(`/auth/authorize?${REQUEST_PARAM}=${props.uuid}`)
		}
	/>
);

// Only the code of a setup has more to show than itself.
const CodePage = lazy(() =>
	import("./setup/CodePage").catch(() => ({ default: PlainCode })),
);

const boot = (mount: HTMLElement) => {
	// The page's first script took the code from the address; a denied or
	// refused request carries none. A setup's request stays there, so that a
	// reload can make another code.
	const { code } = takeAuthReturn();
	const request = requestUuid(
		new URLSearchParams(location.search).get(REQUEST_PARAM),
	);
	// The reports leave out every code by its form, also each one made here later.
	keepOutOfReports(request ? [request] : []);
	handOff(mount, () =>
		render(
			() => (
				<Frame>
					{request ? (
						<CodePage uuid={request} code={code} />
					) : (
						<CliCode
							code={code}
							// The consent page's own state for a link that is not valid.
							malformed={() => location.replace("/auth/authorize")}
						/>
					)}
				</Frame>
			),
			mount,
		),
	);
};

const mount = document.getElementById("auth");
if (mount) {
	boot(mount);
}
