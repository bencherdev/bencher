import CLI from "../../../../../cli/cli.json";
import { type Language, defaultLang } from "../../../i18n/ui";
import { langPath } from "../../../i18n/utils";

/** One value a flag takes, from its list. */
export interface CliValue {
	name: string;
	help?: string;
}

/** A flag or a positional argument, as the CLI defines it. */
export interface CliArg {
	id: string;
	long?: string;
	short?: string;
	heading?: string;
	value_names?: string[];
	takes_value?: boolean;
	repeatable?: boolean;
	required?: boolean;
	env?: string;
	default_values?: string[];
	possible_values?: CliValue[];
	help?: string;
	long_help?: string;
}

/** A command, its arguments, and its subcommands. */
export interface CliCommand {
	/** The words that run it, from `bencher`. */
	path: string[];
	usage: string;
	about?: string;
	long_about?: string;
	args?: CliArg[];
	/** The ids of the backend flags it takes. */
	backend?: string[];
	subcommands?: CliCommand[];
}

/** A run of a command's arguments under one heading. */
export interface ArgGroup {
	/** The CLI's heading; none for the arguments it files under no heading. */
	heading?: string | undefined;
	args: CliArg[];
}

const ROOT = CLI.command as CliCommand;
const BACKEND = CLI.backend as CliArg[];

/** Every command with a page: each one below `bencher`, parents before children. */
export const commands = (): CliCommand[] => {
	const out: CliCommand[] = [];
	const walk = (command: CliCommand) => {
		for (const sub of command.subcommands ?? []) {
			out.push(sub);
			walk(sub);
		}
	};
	walk(ROOT);
	return out;
};

/** The commands directly below `bencher`, which the sidebar lists. */
export const topCommands = (): CliCommand[] => ROOT.subcommands ?? [];

/** A command's slug below the CLI reference: `run`, or `project/key/create`. */
export const commandSlug = (command: Pick<CliCommand, "path">) =>
	command.path.slice(1).join("/");

/** The CLI reference's own path, in a locale. */
export const cliIndexHref = (lang: Language = defaultLang) =>
	`/${langPath(lang)}docs/reference/cli/`;

/** A command's page, in a locale. */
export const commandHref = (
	command: Pick<CliCommand, "path">,
	lang: Language = defaultLang,
) => `${cliIndexHref(lang)}${commandSlug(command)}/`;

/** The command that the leading words of `words` name, the longest that exists. */
export const commandOf = (words: readonly string[]): CliCommand | undefined => {
	const all = commands();
	for (let length = words.length; length > 0; length--) {
		const found = all.find(
			(command) =>
				command.path.slice(1).join(" ") === words.slice(0, length).join(" "),
		);
		if (found) {
			return found;
		}
	}
	return undefined;
};

/** A flag's anchor: its long name, such as `--threshold-metric`, or a positional argument's id. */
export const argAnchor = (arg: CliArg) => (arg.long ? `--${arg.long}` : arg.id);

/** How an argument is written: `--branch <BRANCH>`, `-q, --quiet`, `<PROJECT>`, or `[COMMAND]...`. */
export const argSyntax = (arg: CliArg) => {
	const values = (arg.value_names ?? []).map((name) => `<${name}>`).join(" ");
	if (!(arg.long || arg.short)) {
		const words = (arg.value_names ?? [arg.id.toUpperCase()]).join(" ");
		const name = arg.required ? `<${words}>` : `[${words}]`;
		return arg.repeatable ? `${name}...` : name;
	}
	const names = [arg.short && `-${arg.short}`, arg.long && `--${arg.long}`]
		.filter(Boolean)
		.join(", ");
	return arg.takes_value && values ? `${names} ${values}` : names;
};

/** A command's arguments under their headings, in the CLI's order, then the backend's flags. */
export const argGroups = (command: CliCommand): ArgGroup[] => {
	const groups: ArgGroup[] = [];
	const add = (arg: CliArg) => {
		const heading = arg.heading;
		const group = groups.find((each) => each.heading === heading);
		if (group) {
			group.args.push(arg);
		} else {
			groups.push({ heading, args: [arg] });
		}
	};
	for (const arg of command.args ?? []) {
		add(arg);
	}
	for (const id of command.backend ?? []) {
		const arg = BACKEND.find((each) => each.id === id);
		if (arg) {
			add(arg);
		}
	}
	return groups;
};

/** Every English string a CLI page shows, which each locale translates. */
export const cliStrings = (): Set<string> => {
	const strings = new Set<string>();
	const addArg = (arg: CliArg) => {
		for (const text of [arg.heading, arg.help, arg.long_help]) {
			if (text) {
				strings.add(text);
			}
		}
		for (const value of arg.possible_values ?? []) {
			if (value.help) {
				strings.add(value.help);
			}
		}
	};
	for (const command of commands()) {
		for (const text of [command.about, command.long_about]) {
			if (text) {
				strings.add(text);
			}
		}
		for (const group of argGroups(command)) {
			for (const arg of group.args) {
				addArg(arg);
			}
		}
	}
	return strings;
};
