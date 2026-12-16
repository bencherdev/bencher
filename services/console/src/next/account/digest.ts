/** Every time zone the browser knows, with UTC and `saved`, which it may not list. */
export const timeZonesWith = (saved: string) =>
	[...new Set([...Intl.supportedValuesOf("timeZone"), "UTC", saved])].sort();

/** An hour of the day as a clock in its zone reads it. */
export const clockOf = (hour: number) => `${String(hour).padStart(2, "0")}:00`;
