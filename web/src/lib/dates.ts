// SPDX-License-Identifier: AGPL-3.0-only
// 22 Dec 2026, in the reader's time zone. Date-only values never shift by a day.
const DAY = 86_400_000;
const fmt = (options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat("en-IN", options);
const day = fmt({ day: "numeric", month: "short", year: "numeric" });
const dayUtc = fmt({ day: "numeric", month: "short", year: "numeric", timeZone: "UTC" });
const weekdayUtc = fmt({ weekday: "long", day: "numeric", month: "long", timeZone: "UTC" });
const shortUtc = fmt({ day: "numeric", month: "short", timeZone: "UTC" });
const clock = fmt({ hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
/** One short month name on every system, and no-break spaces so that a date never splits over two lines. */
const tidy = (text: string) => text.replace(/\bSept\b/, "Sep").replace(/ /g, "\u00a0");
const plainDate = (text: string) => /^\d{4}-\d{2}-\d{2}$/.test(text);

export const date = (time: string): string => tidy(plainDate(time) ? dayUtc.format(new Date(time + "T00:00:00Z")) : day.format(new Date(time)));
export const weekday = (isoDate: string): string => weekdayUtc.format(new Date(isoDate.slice(0, 10) + "T00:00:00Z")).replace(",", "");
export const shortDate = (isoDate: string): string => tidy(shortUtc.format(new Date(isoDate.slice(0, 10) + "T00:00:00Z")));

const sameDay = (a: Date, b: Date) => a.toDateString() === b.toDateString();
export function moment(time: string, now = new Date()): string {
  const at = new Date(time);
  if (sameDay(at, now)) return `Today, ${clock.format(at)}`;
  if (sameDay(at, new Date(now.getTime() - DAY))) return `Yesterday, ${clock.format(at)}`;
  return `${date(time)}, ${clock.format(at)}`;
}
/** "2 minutes ago", for counts that age. */
export function ago(time: string, now = Date.now()): string {
  const minutes = Math.floor((now - Date.parse(time)) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes} minute${minutes === 1 ? "" : "s"} ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} hour${hours === 1 ? "" : "s"} ago`;
  return date(time);
}
export const isoDay = (at: Date): string => {
  const local = new Date(at.getTime() - at.getTimezoneOffset() * 60_000);
  return local.toISOString().slice(0, 10);
};
export const daysAgo = (days: number): string => isoDay(new Date(Date.now() - days * DAY));
/** The moment a day begins here, `later` days on, for filters that take a time. Empty when it is not a day. */
export function dayStart(isoDate: string, later = 0): string {
  const [y = 0, m = 0, d = 0] = isoDate.split("-").map(Number), at = plainDate(isoDate) ? new Date(y, m - 1, d + later) : null;
  return at && !Number.isNaN(at.getTime()) ? at.toISOString() : "";
}
/** The server refuses longer times, so the page says it first. Both days count. */
export const MOST_DAYS = 366;
export function rangeProblem(from: string, to: string): string | undefined {
  if (from > to) return "Choose a day after the first one.";
  return (Date.parse(to) - Date.parse(from)) / DAY + 1 > MOST_DAYS ? `Choose at most ${MOST_DAYS} days.` : undefined;
}
/** For <input type="datetime-local">. */
export const toLocalInput = (time: string): string => {
  const at = new Date(time);
  return new Date(at.getTime() - at.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
};
