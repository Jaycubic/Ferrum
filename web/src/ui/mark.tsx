// SPDX-License-Identifier: AGPL-3.0-only
// The mark: an L whose foot, with the rule below it, is the double rule that closes an account.
import { cx } from "./cx";
import s from "./mark.module.css";

export function Mark({ size = 28, className }: { size?: number; className?: string | undefined }) {
  return <svg className={cx(s.mark, className)} width={size} height={size} viewBox="0 0 32 32" aria-hidden="true" focusable="false"><path d="M6 4h6v12.5h14V22H6z" fill="currentColor" /><path className={s.rule} d="M6 25h20v3.5H6z" /></svg>;
}
export const Wordmark = ({ size = 28 }: { size?: number }) => <span className={s.word}><Mark size={size} />Lynerrum</span>;

export interface Line { label: string; value: string }
/** Three lines of an account and what they come to, drawn on ruled paper. */
export function Ledger({ title, lines, sum }: { title: string; lines: Line[]; sum: Line }) {
  return (
    <figure className={s.ledger}><figcaption>{title}</figcaption>
      <dl>{lines.map((l) => <div key={l.label}><dt>{l.label}</dt><dd>{l.value}</dd></div>)}<div className={s.sum}><dt>{sum.label}</dt><dd>{sum.value}</dd></div></dl>
    </figure>
  );
}

export type Scene = "page" | "parcel" | "find" | "closed" | "done";
const OBJECT: Record<Scene, string> = {
  page: "M76 58h26v18H76zM82 64h14M82 70h9",
  parcel: "M70 46l17-8 17 8v20l-17 8-17-8zM70 46l17 8 17-8M87 54v20",
  find: "M94 62l12 12M84 66a13 13 0 1 0 0-26 13 13 0 0 0 0 26Z",
  closed: "M72 52h30v24H72zM78 52v-6a9 9 0 0 1 18 0v6M87 61v6",
  done: "M88 76a17 17 0 1 0 0-34 17 17 0 0 0 0 34ZM80 59l6 6 10-12",
};
/** An open account with nothing in it yet, and beside it what the page is about. */
export const Drawing = ({ of }: { of: Scene }) => (
  <svg className={s.drawing} width="120" height="88" viewBox="0 0 120 88" fill="none" aria-hidden="true" focusable="false">
    <path className={s.sheet} d="M14 6h62v74H14z" /><path className={s.proof} d="M14 6h4v74h-4z" />
    <path className={s.lines} d="M26 20h40M26 31h40M26 42h40M26 53h40" /><path className={s.total} d="M26 64h40M26 68h40" />
    <path className={s.object} d={OBJECT[of]} />
  </svg>
);
