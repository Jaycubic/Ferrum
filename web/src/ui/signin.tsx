// SPDX-License-Identifier: AGPL-3.0-only
// Sign-in by emailed code, for shoppers and wholesale buyers. No password to lose.
import type { Me } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { keyOf, saySignedOut, useSend } from "../lib/api";
import { welcome } from "../lib/host-session";
import { isEmail } from "../lib/india";
import { hasCode } from "../lib/problem";
import { GoogleButton, Or } from "./google";
import { Button, CodeField, Failure, TextField, ui, useForm } from "./kit";

/** `google` is where to go after Google, when the shop offers it.
    With `hostToken` the code opens the account for the user of the page around this panel, once. */
export function CodeSignIn({ onDone, children, hostToken, google }: { onDone: (me: Me) => void; children?: ReactNode; hostToken?: string; google?: string }) {
  const [sent, setSent] = useState<string | null>(null), client = useQueryClient(), code = useRef<HTMLDivElement>(null);
  const form = useForm({ email: "", code: "" }, (v) => sent ? { code: !/^\d{6}$/.test(v.code.trim()) && "The code has 6 digits." } : { email: !isEmail(v.email.trim()) && "Type an email address, such as name@example.com." });
  const send = useSend(shop.sendCode, { done: (_a, email) => setSent(email) });
  const check = useSend((email: string, code: string) => hostToken ? shop.hostSession(hostToken, code) : shop.signIn(email, code), {
    done: (me) => { if (hostToken) void welcome(me); else client.setQueryData(keyOf(shop.me()), me); onDone(me); },
    failed: (error) => { if (hasCode(error, "host_token")) saySignedOut(); },
  });
  useEffect(() => { if (sent) code.current?.querySelector("input")?.focus(); }, [sent]);
  return (
    <form className={ui.stack} noValidate onSubmit={form.submit((v) => void (sent ? check.run(sent, v.code.trim()) : send.run(v.email.trim())))}>
      {!sent ? <>{children}<TextField key="email" label="Email" type="email" inputMode="email" autoComplete="email" {...form.bind("email")} /></>
        : <div ref={code} className={ui.stack}><p role="status">We sent a 6-digit code to <b>{sent}</b>. It works for 10 minutes.</p><CodeField key="code" label="Code" {...form.bind("code")} /></div>}
      <Failure error={send.error ?? check.error} />
      <div className={ui.stack}><Button type="submit" look="primary" wide busy={send.busy || check.busy}>{sent ? "Sign in" : "Send me a code"}</Button>{sent && <Button look="quiet" onClick={() => { setSent(null); check.clear(); form.set("code", ""); }}>Use another email</Button>}</div>
      {google && !sent && <><Or /><GoogleButton start={() => shop.startGoogle(google)} /></>}
    </form>
  );
}
