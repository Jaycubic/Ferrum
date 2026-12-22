// SPDX-License-Identifier: AGPL-3.0-only
// Where the shop delivers, how fast and for how much. Shoppers see the dates that come out of this.
import type { DeliveryRules, DeliveryZone } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { keyOf, useGet, useSend } from "../lib/api";
import { isStatus } from "../lib/problem";
import { STATES } from "../lib/india";
import { Icon } from "../ui/icons";
import { Bones, Button, Check, Failure, IconButton, MoneyField, Note, Proof, SelectField, TextField, ui, useToast } from "../ui/kit";
import { Card, Page } from "../ui/work";
import { useStaff } from "./session";
import { blankZone, checkZones, readPrefixes, zoneFor, type ZoneDraft } from "./zones";
import s from "./desk.module.css";

const CURRENCY = "INR";
export function Delivery() {
  const q = useGet(staff.deliveryRules()), none = isStatus(q.error, 404);
  return (
    <Page title="Delivery" lead="Shoppers see a delivery date for their pincode. It comes from these rules.">
      {q.data ? <Rules saved={q.data} /> : none ? <Rules saved={null} /> : q.error ? <Failure error={q.error} retry={() => void q.refetch()} /> : <Bones rows={8} />}
    </Page>
  );
}
let made = 0;
const draft = (z: DeliveryZone): ZoneDraft => ({ key: ++made, rest: z.prefixes.includes(""), text: z.prefixes.filter(Boolean).join(", "), min: String(z.min_days), max: String(z.max_days), cost: z.cost, free: z.free_above, cod: z.cash_on_delivery });
const fresh = (rest: boolean): ZoneDraft => ({ key: ++made, ...blankZone(rest, CURRENCY) });
const plain = (state: string, zones: ZoneDraft[]) => JSON.stringify([state, zones.map(({ key: _k, ...z }) => z)]);

function Rules({ saved }: { saved: DeliveryRules | null }) {
  const write = useStaff().can("settings:write"), client = useQueryClient(), say = useToast();
  const [state, setState] = useState(saved?.origin_state ?? ""), [zones, setZones] = useState(() => saved?.zones.map(draft) ?? [fresh(true)]), [tried, setTried] = useState(false), [pin, setPin] = useState("");
  const [clean, setClean] = useState(() => saved ? plain(state, zones) : ""), changed = plain(state, zones) !== clean;
  const send = useSend(staff.saveDeliveryRules, { refresh: ["/shop/delivery"], done: (next) => { client.setQueryData(keyOf(staff.deliveryRules()), next); setClean(plain(state, zones)); setTried(false); say("Delivery rules saved. Shoppers see the new dates now."); } });
  const bad = checkZones(zones), noState = !state, set = (key: number, next: Partial<ZoneDraft>) => setZones((old) => old.map((z) => z.key === key ? { ...z, ...next } : z));
  const submit = () => {
    setTried(true);
    if (noState || bad.size) { requestAnimationFrame(() => document.querySelector<HTMLElement>("[aria-invalid=true]")?.focus()); return; }
    void send.run({ origin_state: state, zones: zones.map((z) => ({ prefixes: z.rest ? [""] : readPrefixes(z.text) ?? [], min_days: Number(z.min), max_days: Number(z.max), cost: z.cost ?? { amount: 0, currency: CURRENCY }, free_above: z.free, cash_on_delivery: z.cod })) });
  };
  const hit = /^[1-9]\d{5}$/.test(pin) ? zoneFor(zones, pin) : undefined;
  return (
    <form className={`${ui.stack} ${ui.loose}`} noValidate onSubmit={(e) => { e.preventDefault(); submit(); }}>
      {!saved && !clean && <Note tone="wait">Nothing is set up yet, so shoppers see no delivery date and cannot check out. Fill in one zone to start.</Note>}
      <fieldset disabled={!write} className={s.editor}>
        <div className={`${ui.stack} ${ui.loose}`}>
          {zones.map((z, i) => { const wrong = tried ? bad.get(z.key) : undefined, title = z.rest ? "Everywhere else in India" : readPrefixes(z.text) ? `Pincodes ${z.text.trim()}…` : "New zone"; return (
            <Card key={z.key} title={title} actions={zones.length > 1 && <IconButton icon="trash" label={`Remove: ${title}`} onClick={() => setZones((old) => old.filter((x) => x.key !== z.key))} />}>
              {!z.rest && <TextField label="Pincodes that start with" placeholder="400, 401" hint={i === 0 ? "Put a comma between them. 4 covers a region, 400001 covers one post office." : undefined} value={z.text} error={wrong?.text} onChange={(e) => set(z.key, { text: e.target.value })} />}
              <div className={s.zone}><TextField label="Earliest day" inputMode="numeric" maxLength={2} value={z.min} error={wrong?.min} onChange={(e) => set(z.key, { min: e.target.value.replace(/\D/g, "") })} /><TextField label="Latest day" inputMode="numeric" maxLength={2} value={z.max} error={wrong?.max} onChange={(e) => set(z.key, { max: e.target.value.replace(/\D/g, "") })} /><MoneyField label="Cost" currency={CURRENCY} value={z.cost} error={wrong?.cost} onAmount={(cost) => set(z.key, { cost })} /><MoneyField label="Free from" optional currency={CURRENCY} value={z.free} onAmount={(free) => set(z.key, { free })} /></div>
              <Check label="Cash on delivery" hint="Only shown when the shop offers it." checked={z.cod} onChange={(e) => set(z.key, { cod: e.target.checked })} />
            </Card>); })}
          {write && <div className={ui.row}><Button onClick={() => setZones((old) => { const at = old.findIndex((z) => z.rest), next = [...old]; next.splice(at < 0 ? old.length : at, 0, fresh(false)); return next; })}><Icon name="plus" size={16} />Add a zone</Button>{!zones.some((z) => z.rest) && <Button onClick={() => setZones((old) => [...old, fresh(true)])}>Add everywhere else</Button>}</div>}
        </div>
        <div className={`${ui.stack} ${ui.loose}`}>
          <Card title="Goods leave from"><SelectField label="State" hint="It decides between CGST with SGST, and IGST." value={state} error={tried && noState ? "Choose a state." : undefined} onChange={(e) => setState(e.target.value)}><option value="">Choose a state</option>{STATES.map(([code, name]) => <option key={code} value={code}>{name}</option>)}</SelectField></Card>
          <Card title="Try a pincode"><TextField label="Pincode" required={false} inputMode="numeric" maxLength={6} value={pin} onChange={(e) => setPin(e.target.value.replace(/\D/g, ""))} />
            <div role="status">{hit === null ? <Note tone="wait">No zone covers this pincode. Shoppers there cannot order.</Note> : hit && <Note tone="ok">{hit.prefix ? <>Pincodes that start with {hit.prefix}</> : "Everywhere else"}: {hit.zone.min || "?"} to {hit.zone.max || "?"} days.</Note>}</div>
          </Card>
          <Proof title="Which zone wins?">The longest start that fits. With zones for 4 and for 400, the pincode 400001 uses the zone for 400.</Proof>
        </div>
      </fieldset>
      <Failure error={send.error} />
      {write && <div className={s.savebar}><span className="soft" role="status">{changed ? "You have unsaved changes." : "Everything is saved."}</span><Button type="submit" look="primary" busy={send.busy} disabled={!changed}>Save delivery rules</Button></div>}
    </form>
  );
}
