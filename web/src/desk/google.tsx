// SPDX-License-Identifier: AGPL-3.0-only
// The shop's own client at Google. Its secret goes in and never comes back.
import type { GoogleSignIn } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { keyOf, useGet, useSend } from "../lib/api";
import { Button, Failure, Load, Note, PasswordField, Secret, Switch, Tag, TextField, ui, useForm, useToast } from "../ui/kit";
import { Card, Page } from "../ui/work";
import { useFresh, useStaff } from "./session";
import s from "./desk.module.css";

const isReturn = (text: string) => { try { const u = new URL(text); return (u.protocol === "https:" || u.hostname === "localhost" || u.hostname === "127.0.0.1") && !u.search && !u.hash; } catch { return false; } };
export function GoogleSettings() {
  const q = useGet(staff.googleSignIn());
  return <Page title="Google sign-in" lead="Let customers and staff sign in with the Google account they already have."><Load of={q}>{(v) => <Editor saved={v} />}</Load></Page>;
}
function Editor({ saved }: { saved: GoogleSignIn }) {
  const write = useStaff().can("settings:write"), client = useQueryClient(), say = useToast(), fresh = useFresh(), [on, setOn] = useState(saved.enabled), [other, setOther] = useState(saved.shop_redirect_uri_set);
  const first = { client_id: saved.client_id ?? "", client_secret: "", shop_redirect_uri: saved.shop_redirect_uri };
  const form = useForm(first, (v) => ({
    client_id: !/^[\w-]+\.apps\.googleusercontent\.com$/.test(v.client_id.trim()) && "It ends with .apps.googleusercontent.com.",
    client_secret: v.client_secret.trim() ? v.client_secret.trim().length < 8 && "This is too short to be a client secret." : (!saved.secret_set || v.client_id.trim() !== saved.client_id) && "This client ID needs its own secret. Copy it from Google.",
    shop_redirect_uri: other && !isReturn(v.shop_redirect_uri.trim()) && "Type a whole address that starts with https://.",
  }));
  const send = useSend(staff.saveGoogleSignIn, { again: fresh.again, refresh: ["/v1/session/options"], done: (next) => { client.setQueryData(keyOf(staff.googleSignIn()), next); form.reset({ client_id: next.client_id ?? "", client_secret: "", shop_redirect_uri: next.shop_redirect_uri }); setOther(next.shop_redirect_uri_set); say(next.enabled ? "Saved. The Google button is on both sign-in pages." : "Saved. Google sign-in is off."); } });
  const v = form.values, changed = on !== saved.enabled || v.client_id !== (saved.client_id ?? "") || v.client_secret !== "" || other !== saved.shop_redirect_uri_set || (other && v.shop_redirect_uri !== saved.shop_redirect_uri);
  return (
    <><form className={`${ui.stack} ${ui.loose}`} noValidate onSubmit={form.submit((x) => fresh.ask(() => void send.run({ enabled: on, client_id: x.client_id.trim(), ...(x.client_secret.trim() ? { client_secret: x.client_secret.trim() } : {}), /* Left out, the shop goes back to its own address. */ ...(other ? { shop_redirect_uri: x.shop_redirect_uri.trim() } : {}) })))}>
      <fieldset disabled={!write} className={s.editor}>
        <Card title="Your client at Google" actions={<Tag tone={saved.enabled ? "ok" : "plain"}>{saved.enabled ? "On" : "Off"}</Tag>}>
          <Switch label="Show “Continue with Google”" hint="Signing in with an email code or a password still works." checked={on} onChange={(e) => setOn(e.target.checked)} />
          <TextField label="Client ID" autoComplete="off" spellCheck={false} {...form.bind("client_id")} />
          <PasswordField label="Client secret" optional={saved.secret_set} autoComplete="off" hint={saved.secret_set ? "One is saved. Leave this empty to keep it." : "We encrypt it and never show it again."} {...form.bind("client_secret")} />
          <div><p className={ui.label}>Google sends customers back here</p>{other ? <TextField label="Return address for customers" hideLabel type="url" hint="Only when another website stands in front of this shop." {...form.bind("shop_redirect_uri")} /> : saved.shop_redirect_uri_set ? <p>The shop's own address. You see it here once you save.</p> : <><Secret label="Return address for customers" value={saved.shop_redirect_uri} />{write && <Button look="quiet" onClick={() => setOther(true)}>My shop is part of another website</Button>}</>}{other && write && <Button look="quiet" onClick={() => { setOther(false); form.set("shop_redirect_uri", saved.shop_redirect_uri); }}>Use the shop's own address</Button>}</div>
          <div><p className={ui.label}>Google sends staff back here</p><Secret label="Return address for staff" value={saved.desk_redirect_uri} /></div>
        </Card>
        <Card title="How to set it up">
          <ol className={s.steps}>
            <li><span>Open the <a href="https://console.cloud.google.com/apis/credentials" target="_blank" rel="noreferrer">credentials page at Google</a> with the shop's own Google account.</span></li>
            <li><span>Create an OAuth client ID of the type “Web application”.</span></li>
            <li><span>Under “Authorised redirect URIs”, add both return addresses from this page.</span></li>
            <li><span>Copy the client ID and the client secret into this page, switch it on and save.</span></li>
          </ol>
          <Note>Staff can use Google only with the email address you invited. Nobody gets into Desk without an invitation.</Note>
        </Card>
      </fieldset>
      <Failure error={send.error} />
      {write && <div className={ui.row}><Button type="submit" look="primary" busy={send.busy} disabled={!changed}>Save Google sign-in</Button><span className="soft" role="status">{changed ? "You have unsaved changes." : "Everything is saved."}</span></div>}
    </form>{fresh.dialog}</>
  );
}
