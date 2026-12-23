// SPDX-License-Identifier: AGPL-3.0-only
// Everything the shop has, in one file, for an owner who moves away or keeps a copy.
import * as staff from "@lynerrum/client/staff";
import type { Takeout } from "@lynerrum/client/staff";
import { useEffect, useState } from "react";
import { keyOf, queries, useGet, useSend } from "../lib/api";
import { isoDay, moment } from "../lib/dates";
import { bytes } from "../lib/quantity";
import { Icon } from "../ui/icons";
import { Button, Confirm, Empty, Failure, Load, Note, Table, Tag, ui, useDownload, useToast, type Tone } from "../ui/kit";
import { Card, Page } from "../ui/work";
import { useFresh, useStaff } from "./session";

const STATE: Record<Takeout["state"], [Tone, string]> = { waiting: ["wait", "Waiting"], running: ["go", "Being made"], ready: ["ok", "Ready"], taken: ["plain", "Downloaded"], failed: ["stop", "Failed"] };
const busy = (t: Takeout) => t.state === "waiting" || t.state === "running";

export function ShopData() {
  return useStaff().can("reports:export") ? <Takeouts /> : <Page title="Take your data"><Card><Empty title="You cannot take the data">This also needs the permission “Download data”. Ask someone who manages staff.</Empty></Card></Page>;
}
function Takeouts() {
  const list = useGet(staff.takeouts(), { stale: 5_000 }), working = list.data?.some(busy) ?? false, fresh = useFresh(), say = useToast(), download = useDownload(), [take, setTake] = useState<Takeout | null>(null);
  const { refetch } = list;
  useEffect(() => { if (!working) return; const timer = setInterval(() => void refetch(), 5_000); return () => clearInterval(timer); }, [working, refetch]);
  const refresh = ["/v1/takeouts"], ask = useSend(staff.askTakeout, { again: fresh.again, refresh, done: () => say("The file is being made. You can leave this page.") });
  const get = useSend(staff.downloadTakeout, {
    again: fresh.again, refresh, done: (file) => { download(`shop-data-${isoDay(new Date())}.ndjson`, "application/x-ndjson", file); setTake(null); say("Downloaded. Keep this file in a safe place."); },
    // The server deletes the file while it sends it, so a broken download is gone too.
    failed: () => void queries.invalidateQueries({ queryKey: keyOf(staff.takeouts()) }),
  });
  return (
    <Page title="Take your data" lead="One file with everything this shop holds: products, prices, stock, orders, customers, money and the journal." actions={<Button look="primary" busy={ask.busy} disabled={working || !list.data} onClick={() => fresh.ask(() => void ask.run())}>Make a new file</Button>}>
      <Failure error={ask.error} />
      <Load of={list}>{(all) => all.length ? <Table label="Files with your data" rows={all} id={(t) => t.id} columns={[
        { head: "Asked", cell: (t) => moment(t.asked_at) }, { head: "State", cell: (t) => <Tag tone={STATE[t.state][0]}>{STATE[t.state][1]}</Tag> }, { head: "Changed", cell: (t) => moment(t.changed_at) }, { head: "Size", right: true, cell: (t) => t.bytes ? bytes(t.bytes) : "Not known yet" },
        { head: "Action", hideHead: true, right: true, cell: (t) => t.state === "ready" && <Button onClick={() => setTake(t)}><Icon name="download" size={16} />Download</Button> },
      ]} /> : <Card><Empty title="No files yet">It takes a few minutes. You can leave this page and come back within two days.</Empty></Card>}</Load>
      <div className={ui.stack}><p className="small soft">The file has one JSON row on each line. Passwords, keys and other secrets are left out.</p></div>
      <Confirm title="Download everything?" open={take !== null} onClose={() => { setTake(null); get.clear(); }} yes="Download" busy={get.busy} error={get.error} onYes={() => { if (take) fresh.ask(() => void get.run(take.id)); }}><Note tone="wait">This works once. The file is deleted while it is sent, so if the download breaks, make a new one.</Note><p>It holds personal data of every customer. Store it where only you can open it.</p></Confirm>{fresh.dialog}
    </Page>
  );
}
