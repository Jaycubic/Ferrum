// SPDX-License-Identifier: AGPL-3.0-only
// How money comes in, and where the gateway and Lynerrum disagree. Keys go in and never come back.
import type { PaymentDifference, PaymentSettings } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Link } from "react-router";
import { keyOf, useGet, useSend } from "../lib/api";
import { moment } from "../lib/dates";
import { Button, Check, Empty, Failure, Load, Note, Secret, Table, Tag, TextField, ui, useForm, useToast } from "../ui/kit";
import { Card, Page } from "../ui/work";
import { useFresh, useStaff } from "./session";
import s from "./desk.module.css";

const KIND: Record<PaymentDifference["kind"], string> = { amount: "The gateway took another amount", currency: "The gateway used another currency", stuck: "The gateway gives no result", refunded_elsewhere: "Refunded at the gateway, not here", refund: "A refund did not go through" };
export function Payments() {
  const { can } = useStaff(), q = useGet(staff.paymentSettings()), wrong = useGet(can("orders:read") ? staff.paymentDifferences() : null);
  return (
    <Page title="Payments" lead="Connect a payment gateway and watch for payments that do not match.">
      <Load of={q}>{(v) => <Editor saved={v} />}</Load>
      {can("orders:read") && <Card title="Payments that need a person"><Load of={wrong}>{(all) => all.length ? <Table label="Payments that need a person" rows={all} id={(d) => `${d.payment_id} ${d.kind}`} columns={[{ head: "What is wrong", cell: (d) => <Tag tone="stop">{KIND[d.kind]}</Tag> }, { head: "Payment", cell: (d) => <span className={s.hash}>{d.payment_id.slice(0, 8)}</span> }, { head: "Seen", right: true, cell: (d) => `${d.times} ${d.times === 1 ? "time" : "times"}` }, { head: "Last", cell: (d) => moment(d.last_at) }]} /> : <Empty title="Everything matches">Lynerrum compares its books with the gateway by itself.</Empty>}</Load></Card>}
    </Page>
  );
}
function Editor({ saved }: { saved: PaymentSettings }) {
  const write = useStaff().can("settings:write"), client = useQueryClient(), say = useToast(), fresh = useFresh(), [on, setOn] = useState({ test: saved.test, cod: saved.cod, credit: saved.credit, razorpay: saved.razorpay }), [typing, setTyping] = useState(false);
  const blank = { key_id: "", secret: "", hook_secret: "" }, keys = useForm(blank, (v) => typing ? { key_id: !/^rzp_(test|live)_\w+$/.test(v.key_id.trim()) && "It starts with rzp_test_ or rzp_live_.", secret: !v.secret.trim() && "Copy the key secret from Razorpay.", hook_secret: v.hook_secret.trim().length < 16 && "Use 16 characters or more." } : {});
  const send = useSend(staff.savePaymentSettings, { again: fresh.again, done: (next) => { client.setQueryData(keyOf(staff.paymentSettings()), next); setTyping(false); keys.reset(blank); say("Payment settings saved."); } });
  const flip = (k: keyof typeof on, value: boolean) => { setOn((o) => ({ ...o, [k]: value })); if (k === "razorpay" && value && !saved.razorpay_key_id) setTyping(true); };
  const changed = typing || Object.entries(on).some(([k, v]) => saved[k as keyof typeof on] !== v), missing = on.razorpay && !saved.razorpay_key_id && !typing;
  return (
    <><form className={`${ui.stack} ${ui.loose}`} noValidate onSubmit={keys.submit((v) => { if (!missing) fresh.ask(() => void send.run({ ...on, ...(typing ? { razorpay_keys: { key_id: v.key_id.trim(), secret: v.secret.trim(), hook_secret: v.hook_secret.trim() } } : {}) })); })}>
      <fieldset disabled={!write} className={s.editor}>
        <Card title="Razorpay" actions={saved.razorpay_key_id ? <Tag tone={saved.razorpay ? "ok" : "plain"}>{saved.razorpay ? "On" : "Off"}</Tag> : <Tag tone="wait">Not connected</Tag>}>
          <Check label="Take UPI, cards and net banking" checked={on.razorpay} onChange={(e) => flip("razorpay", e.target.checked)} />
          {saved.razorpay_key_id && !typing && <div className={ui.row}><span>Key <b>{saved.razorpay_key_id}</b></span>{write && <Button onClick={() => setTyping(true)}>Change keys</Button>}</div>}
          {typing && <><TextField label="Key ID" autoComplete="off" {...keys.bind("key_id")} /><TextField label="Key secret" type="password" autoComplete="off" hint="We encrypt it and never show it again." {...keys.bind("secret")} /><TextField label="Webhook secret" type="password" autoComplete="off" hint="Choose one yourself, then type the same one at Razorpay." {...keys.bind("hook_secret")} />{saved.razorpay_key_id && <div><Button look="quiet" onClick={() => { setTyping(false); keys.reset(blank); }}>Keep the saved keys</Button></div>}</>}
          {missing && <Note tone="wait">Razorpay needs keys first. <Button look="quiet" onClick={() => setTyping(true)}>Type the keys</Button></Note>}
          <div><p className={ui.label}>Razorpay sends its messages here</p><Secret label="Webhook address for Razorpay" value={window.location.origin + saved.razorpay_hook_path} /><p className="small soft">Paste it at Razorpay under Webhooks.</p></div>
        </Card>
        <Card title="Other ways"><Check label="Cash on delivery" checked={on.cod} onChange={(e) => flip("cod", e.target.checked)} /><Check label="Credit for trade accounts" checked={on.credit} onChange={(e) => flip("credit", e.target.checked)} /><Check label="Test payments" hint="No money moves. Switch this off before you open." checked={on.test} onChange={(e) => flip("test", e.target.checked)} /><p className="small soft">Choose which of these shoppers see under <Link to="/settings/shop">Shop and theme</Link>.</p></Card>
      </fieldset>
      <Failure error={send.error} />
      {write && <div className={ui.row}><Button type="submit" look="primary" busy={send.busy} disabled={!changed}>Save payment settings</Button><span className="soft" role="status">{changed ? "You have unsaved changes." : "Everything is saved."}</span></div>}
    </form>{fresh.dialog}</>
  );
}
