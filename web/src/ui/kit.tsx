// SPDX-License-Identifier: AGPL-3.0-only
import type { Block, Media, Money } from "@lynerrum/client";
import { createContext, use, useCallback, useEffect, useId, useMemo, useRef, useState, type ComponentProps, type FormEvent, type ReactNode } from "react";
import { Link, type LinkProps } from "react-router";
import type { ListState } from "../lib/api";
import { format, parse, plain, symbolOf } from "../lib/money";
import { explain, reference } from "../lib/problem";
import { snap, snapReason } from "../lib/quantity";
import { Icon, type IconName } from "./icons";
import s from "./ui.module.css";

export { s as ui };
export const cx = (...names: (string | false | null | undefined)[]): string => names.filter(Boolean).join(" ");

type Look = "primary" | "danger" | "quiet" | "icon";
export function Button({ look, busy, wide, className, children, disabled, type = "button", ...rest }: ComponentProps<"button"> & { look?: Look; busy?: boolean; wide?: boolean }) {
  return <button type={type} className={cx(s.btn, look && s[look], busy && s.busy, wide && s.wide, className)} disabled={disabled} aria-disabled={busy || undefined} aria-busy={busy || undefined} {...rest}
    onClick={busy ? (e) => e.preventDefault() : rest.onClick}>{children}</button>;
}
export function ButtonLink({ look, wide, className, ...rest }: LinkProps & { look?: Look; wide?: boolean }) {
  return <Link className={cx(s.btn, look && s[look], wide && s.wide, className)} {...rest} />;
}
export function IconButton({ icon, label, ...rest }: Omit<ComponentProps<"button">, "children"> & { icon: IconName; label: string }) {
  return <Button look="icon" aria-label={label} title={label} {...rest}><Icon name={icon} /></Button>;
}

interface Extra { label: ReactNode; hint?: ReactNode; error?: string | undefined; optional?: boolean; hideLabel?: boolean }
function Shell({ id, label, hint, error, optional, hideLabel, children }: Extra & { id: string; children: ReactNode }) {
  return (
    <div className={s.field}>
      <label className={hideLabel ? "sr" : s.label} htmlFor={id}>{label}{optional && <span className={s.opt}> (optional)</span>}</label>
      {children}
      {hint && <p className={s.hint} id={`${id}-hint`}>{hint}</p>}
      {error && <p className={s.bad} id={`${id}-bad`}><Icon name="alert" size={16} />{error}</p>}
    </div>
  );
}
const describe = (id: string, x: Extra) => ({ "aria-invalid": x.error ? true : undefined, "aria-describedby": cx(x.hint ? `${id}-hint` : "", x.error ? `${id}-bad` : "") || undefined });
const pick = <T extends Extra>({ label, hint, error, optional, hideLabel, ...rest }: T) => ({ extra: { label, hint, error, optional: optional ?? false, hideLabel: hideLabel ?? false } as Extra, rest });

export function TextField(props: Extra & ComponentProps<"input">) {
  const auto = useId(), { extra, rest } = pick(props), id = rest.id ?? auto;
  return <Shell id={id} {...extra}><input type="text" {...rest} id={id} required={!extra.optional && rest.required !== false} className={cx(s.input, rest.className)} {...describe(id, extra)} /></Shell>;
}
export function TextArea(props: Extra & ComponentProps<"textarea">) {
  const auto = useId(), { extra, rest } = pick(props), id = rest.id ?? auto;
  return <Shell id={id} {...extra}><textarea {...rest} id={id} className={cx(s.input, rest.className)} {...describe(id, extra)} /></Shell>;
}
export function SelectField(props: Extra & ComponentProps<"select">) {
  const auto = useId(), { extra, rest } = pick(props), id = rest.id ?? auto;
  return <Shell id={id} {...extra}><select {...rest} id={id} className={cx(s.input, rest.className)} {...describe(id, extra)} /></Shell>;
}
/** Holds what was typed, and reports an amount only when it is one. */
export function MoneyField({ value, currency, onAmount, ...props }: Omit<Extra & ComponentProps<"input">, "value" | "onChange"> & { value: Money | null; currency: string; onAmount: (money: Money | null) => void }) {
  const auto = useId(), { extra, rest } = pick(props), id = rest.id ?? auto;
  const [text, setText] = useState(plain(value));
  const [seen, setSeen] = useState(value?.amount);
  if (value?.amount !== seen) { setSeen(value?.amount); if (parse(text, currency)?.amount !== value?.amount) setText(plain(value)); }
  const unreadable = text.trim() !== "" && parse(text, currency) === null;
  const shown: Extra = { ...extra, error: extra.error ?? (unreadable ? "Type an amount, such as 1299 or 1299.50." : undefined) };
  return <Shell id={id} {...shown}><div className={s.prefix}><span aria-hidden="true">{symbolOf(currency)}</span>
    <input {...rest} type="text" id={id} inputMode="decimal" className={cx(s.input, "num")} value={text} {...describe(id, shown)}
      onChange={(e) => { setText(e.target.value); const m = parse(e.target.value, currency); setSeen(m?.amount); onAmount(m); }} /></div></Shell>;
}
export function Check({ label, hint, ...rest }: Omit<ComponentProps<"input">, "type"> & { label: ReactNode; hint?: ReactNode }) {
  return <label className={s.check}><input type="checkbox" {...rest} /><span>{label}</span>{hint && <small>{hint}</small>}</label>;
}

export interface Form<T> {
  values: T; set: <K extends keyof T>(name: K, value: T[K]) => void; reset: (values: T) => void;
  errors: Partial<Record<keyof T, string>>;
  bind: (name: keyof T & string) => { name: string; value: string; error: string | undefined; onChange: (e: { target: { value: string } }) => void; onBlur: () => void };
  /** Checks everything, moves to the first mistake, and runs `go` when there is none. */
  submit: (go: (values: T) => void) => (e: FormEvent) => void;
}
export function useForm<T extends object>(initial: T, check: (values: T) => Partial<Record<keyof T, string | false | undefined>> = () => ({})): Form<T> {
  const [values, reset] = useState(initial);
  const [touched, setTouched] = useState<Partial<Record<keyof T, boolean>>>({});
  const [tried, setTried] = useState(false);
  const all = check(values);
  const errors: Partial<Record<keyof T, string>> = {};
  for (const key of Object.keys(all) as (keyof T)[]) { const bad = all[key]; if (typeof bad === "string" && bad && (tried || touched[key])) errors[key] = bad; }
  const set: Form<T>["set"] = (name, value) => reset((old) => ({ ...old, [name]: value }));
  return {
    values, set, reset, errors,
    bind: (name) => ({
      name, value: String(values[name] ?? ""), error: errors[name],
      onChange: (e) => set(name, e.target.value as T[typeof name]),
      onBlur: () => { if (String(values[name] ?? "") !== "") setTouched((t) => ({ ...t, [name]: true })); },
    }),
    submit: (go) => (e) => {
      e.preventDefault();
      setTried(true);
      if (!Object.values(all).some(Boolean)) { go(values); return; }
      // A page that checks several forms at once gives no element, and moves the focus itself.
      const form = e.currentTarget as HTMLElement | null;
      requestAnimationFrame(() => form?.querySelector<HTMLElement>("[aria-invalid=true]")?.focus());
    },
  };
}

export type Tone = "ok" | "wait" | "stop" | "go" | "plain";
export const Tag = ({ tone = "plain", children }: { tone?: Tone; children: ReactNode }) => <span className={cx(s.tag, tone !== "plain" && s[tone])}>{children}</span>;
export const Amount = ({ of, exact, sign, className }: { of: Money; exact?: boolean; sign?: boolean; className?: string }) =>
  <span className={cx("num", className)}>{format(of, { exact: exact ?? false, sign: sign ?? false })}</span>;

export interface ProofRow { label: ReactNode; value: ReactNode; sum?: boolean }
/** Appears only with evidence: no rows and no text, no component. */
export function Proof({ title, rows = [], children, open }: { title: string; rows?: ProofRow[]; children?: ReactNode; open?: boolean }) {
  if (!rows.length && !children) return null;
  return (
    <details className={s.proof} open={open}>
      <summary>{title}<Icon name="down" size={16} /></summary>
      {rows.length > 0 && <dl className="num">{rows.map((r, i) => <ProofPair key={i} {...r} />)}</dl>}
      {children && <div className={s.note}>{children}</div>}
    </details>
  );
}
const ProofPair = ({ label, value, sum }: ProofRow) => <><dt className={sum ? s.sum : undefined}>{label}</dt><dd className={sum ? s.sum : undefined}>{value}</dd></>;

export function Note({ tone = "plain", children, action, live }: { tone?: "plain" | "bad" | "wait" | "ok"; children: ReactNode; action?: ReactNode; live?: boolean }) {
  const icon: IconName = tone === "ok" ? "check" : tone === "plain" ? "info" : "alert";
  return <div className={cx(s.msg, tone === "bad" && s.msgbad, tone === "wait" && s.msgwait, tone === "ok" && s.msgok)} role={tone === "bad" ? "alert" : live ? "status" : undefined}><Icon name={icon} /><div>{children}</div>{action}</div>;
}
export function Failure({ error, retry }: { error: unknown; retry?: () => void }) {
  if (!error) return null;
  const id = reference(error);
  return <Note tone="bad" action={retry && <Button onClick={retry}>Try again</Button>}>{explain(error)}{id && <span className="small soft"> Reference: {id}</span>}</Note>;
}
export function Empty({ title, children, action }: { title: string; children?: ReactNode; action?: ReactNode }) {
  return <div className={s.empty}><h2>{title}</h2>{children && <p className="soft">{children}</p>}{action}</div>;
}
export const Bone = ({ w = "100%", h = "1rem" }: { w?: string; h?: string }) => <span className={s.bone} style={{ width: w, height: h }} />;
export function Bones({ rows = 6 }: { rows?: number }) {
  return <div className={s.bones} role="status" data-waiting><span className="sr">Loading</span>{Array.from({ length: rows }, (_, i) => <Bone key={i} w={`${92 - ((i * 17) % 40)}%`} h="1.25rem" />)}</div>;
}
/** Loading, failure or the answer, in that order. */
export function Load<T>({ of, children, bones, gone }: { of: { data?: T | undefined; error: unknown; isPending: boolean; refetch: () => unknown }; children: (data: T) => ReactNode; bones?: ReactNode; gone?: (error: unknown) => ReactNode }) {
  if (of.data !== undefined) return <>{children(of.data)}</>;
  if (of.isPending) return <>{bones ?? <Bones />}</>;
  return <>{gone?.(of.error) ?? <Failure error={of.error} retry={() => void of.refetch()} />}</>;
}

export interface Column<T> { head: string; cell: (row: T) => ReactNode; right?: boolean; hideHead?: boolean }
export function Table<T>({ rows, columns, label, id }: { rows: readonly T[]; columns: Column<T>[]; label: string; id: (row: T, index: number) => string | number }) {
  return (
    <div className={s.frame} role="region" aria-label={label} tabIndex={0}>
      <table className={s.table}>
        <thead><tr>{columns.map((c) => <th key={c.head} scope="col" className={c.right ? s.right : undefined}>{c.hideHead ? <span className="sr">{c.head}</span> : c.head}</th>)}</tr></thead>
        <tbody>{rows.map((row, i) => <tr key={id(row, i)}>{columns.map((c) => <td key={c.head} className={c.right ? s.right : undefined}>{c.cell(row)}</td>)}</tr>)}</tbody>
      </table>
    </div>
  );
}
/** A table with every state a list can be in. */
export function ListTable<T>({ list, empty, ...rest }: { list: ListState<T>; empty: ReactNode; columns: Column<T>[]; label: string; id: (row: T, index: number) => string | number }) {
  if (list.loading) return <div className={s.panel}><Bones rows={8} /></div>;
  if (list.error) return <Failure error={list.error} retry={list.retry} />;
  if (!list.items.length) return <div className={s.panel}>{empty}</div>;
  return <div className={cx(s.stack, s.tight)}><Table rows={list.items} {...rest} /><More list={list} /></div>;
}
export const More = ({ list }: { list: Pick<ListState<unknown>, "more" | "loadingMore"> }) => list.more && <Button busy={list.loadingMore} onClick={list.more}>Show more</Button>;

export function Quantity({ value, pack = 1, available, label, onChange, min = 0, onReason }: { value: number; pack?: number; available: number; label: string; min?: number; onChange: (n: number) => void; onReason?: (text: string) => void }) {
  const [text, setText] = useState<string | null>(null);
  const set = (wanted: number) => {
    const got = Math.max(min, snap(wanted, pack, available));
    onReason?.(snapReason(wanted, got, pack, available));
    setText(null);
    if (got !== value) onChange(got);
  };
  const commit = () => { if (text !== null) set(Number.parseInt(text, 10) || 0); };
  return (
    <span className={s.step}>
      <button type="button" aria-label={`Fewer ${label}`} disabled={value <= min} onClick={() => set(value - pack)}><Icon name="minus" size={16} /></button>
      <input inputMode="numeric" aria-label={`Quantity of ${label}`} value={text ?? String(value)} onFocus={(e) => e.target.select()} onChange={(e) => setText(e.target.value.replace(/\D/g, "").slice(0, 7))} onBlur={commit}
        onKeyDown={(e) => { if (e.key === "Enter") { e.preventDefault(); commit(); } if (e.key === "ArrowUp") { e.preventDefault(); set(value + pack); } if (e.key === "ArrowDown") { e.preventDefault(); set(Math.max(min, value - pack)); } }} />
      <button type="button" aria-label={`More ${label}`} disabled={value + pack > available} onClick={() => set(value + pack)}><Icon name="plus" size={16} /></button>
    </span>
  );
}

export function Dialog({ title, open, onClose, children, wide }: { title: string; open: boolean; onClose: () => void; children: ReactNode; wide?: boolean }) {
  const ref = useRef<HTMLDialogElement>(null), id = useId();
  useEffect(() => { const d = ref.current; if (!d) return; if (open && !d.open) d.showModal(); if (!open && d.open) d.close(); }, [open]);
  if (!open) return null;
  return (
    <dialog ref={ref} className={cx(s.dialog, wide && s.dwide)} aria-labelledby={id} onClose={onClose} onCancel={(e) => { if (e.target === ref.current) onClose(); }}>
      <div className={s.dhead}><h2 id={id}>{title}</h2><IconButton icon="close" label="Close" onClick={onClose} /></div>
      <div className={s.dbody}>{children}</div>
    </dialog>
  );
}
/** Asks before something that is hard to undo. */
export function Confirm({ title, open, onClose, onYes, yes, no = "Go back", busy, error, children, danger }: { title: string; open: boolean; onClose: () => void; onYes: () => void; yes: string; no?: string; busy?: boolean; error?: unknown; children: ReactNode; danger?: boolean }) {
  return <Dialog title={title} open={open} onClose={onClose}><div className={s.stack}>{children}</div><Failure error={error} />
    <div className={s.dfoot}><Button onClick={onClose}>{no}</Button><Button look={danger ? "danger" : "primary"} busy={busy ?? false} onClick={onYes}>{yes}</Button></div></Dialog>;
}

const Toasts = createContext<(text: string) => void>(() => undefined);
export const useToast = () => use(Toasts);
export function ToastHost({ children }: { children: ReactNode }) {
  const [items, setItems] = useState<{ id: number; text: string }[]>([]);
  const next = useRef(0);
  const say = useCallback((text: string) => {
    const id = ++next.current;
    setItems((old) => [...old.slice(-2), { id, text }]);
    setTimeout(() => setItems((old) => old.filter((t) => t.id !== id)), 6000);
  }, []);
  return <Toasts value={say}>{children}<div className={s.toasts} role="status" data-noprint>{items.map((t) => <div key={t.id} className={s.toast}>{t.text}</div>)}</div></Toasts>;
}

export function Picture({ media, sizes, eager }: { media: Media | null | undefined; sizes?: string; eager?: boolean }) {
  if (!media) return <span className={cx(s.pic, s.nopic)}><Icon name="box" size={32} label="No picture yet" /></span>;
  return <img className={s.pic} src={media.url} alt={media.alt} width={media.width} height={media.height} sizes={sizes} loading={eager ? "eager" : "lazy"} decoding="async" fetchPriority={eager ? "high" : "auto"} />;
}
export function Stars({ rating }: { rating: { average_tenths: number; count: number } }) {
  const value = `${Math.floor(rating.average_tenths / 10)}.${rating.average_tenths % 10}`;
  return <span className={s.stars}><Icon name="star" size={14} /><span className="num"><span className="sr">Rated </span><b>{value}</b><span className="sr"> out of 5</span> <span className="soft">({rating.count}<span className="sr"> reviews</span>)</span></span></span>;
}
export function Blocks({ blocks }: { blocks: Block[] }) {
  return <div className={s.blocks}>{blocks.map((b, i) => b.type === "heading" ? <h3 key={i}>{b.text}</h3> : b.type === "list" ? <ul key={i}>{b.items.map((t, j) => <li key={j}>{t}</li>)}</ul> : <p key={i}>{b.text}</p>)}</div>;
}
export function Secret({ value, label }: { value: string; label: string }) {
  const say = useToast();
  return <div className={s.secret}><code role="group" aria-label={label} tabIndex={0}>{value}</code><Button onClick={() => { void navigator.clipboard.writeText(value).then(() => say("Copied"), () => say("Copying is blocked here. Select the text and copy it.")); }}><Icon name="copy" size={16} />Copy</Button></div>;
}
export function KeyValues({ rows }: { rows: [ReactNode, ReactNode][] }) {
  return <dl className={s.kv}>{rows.filter(([, v]) => v !== null && v !== undefined && v !== "").map(([k, v], i) => <Pair key={i} k={k} v={v} />)}</dl>;
}
const Pair = ({ k, v }: { k: ReactNode; v: ReactNode }) => <><dt>{k}</dt><dd>{v}</dd></>;

export function useTitle(title: string): void { useEffect(() => { document.title = title; }, [title]); }
export function useDebounced<T>(value: T, ms = 200): T {
  const [slow, setSlow] = useState(value);
  useEffect(() => { const t = setTimeout(() => setSlow(value), ms); return () => clearTimeout(t); }, [value, ms]);
  return slow;
}
/** A file made in the browser, without a server route. */
export function useDownload(): (name: string, type: string, data: string | Blob) => void {
  return useMemo(() => (name, type, data) => {
    const url = URL.createObjectURL(new Blob([data], { type }));
    const a = Object.assign(document.createElement("a"), { href: url, download: name });
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }, []);
}
