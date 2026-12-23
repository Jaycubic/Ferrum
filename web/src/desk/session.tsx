// SPDX-License-Identifier: AGPL-3.0-only
import type { StaffSession } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useQueryClient } from "@tanstack/react-query";
import { createContext, use, useState, type ReactNode } from "react";
import { useLocation, useNavigate, useParams } from "react-router";
import { keyOf, useGet, useSend } from "../lib/api";
import { isEmail } from "../lib/india";
import { explain, hasCode } from "../lib/problem";
import { Gate } from "../ui/gate";
import { BackToSignIn, GoogleButton, GoogleReturn, Or } from "../ui/google";
import { Button, CodeField, Dialog, Failure, Note, PasswordField, TextField, ui, useForm } from "../ui/kit";
import { useFramed } from "../ui/panel";

export const Session = createContext<StaffSession | null>(null);
export function useStaff(): StaffSession & { can: (need?: string) => boolean } {
  const s = use(Session);
  if (!s) throw new Error("no staff session");
  return { ...s, can: (need) => !need || s.staff.permissions.includes(need) };
}
const code = (text: string) => !/^\d{6}$/.test(text.trim()) && !/^[a-z0-9-]{8,24}$/i.test(text.trim()) && "Type the 6 digits, or a recovery code.";

export function SignIn() {
  const client = useQueryClient(), [step, setStep] = useState<"password" | "code">("password"), { pathname } = useLocation(), framed = useFramed();
  // Google refuses to open inside a frame, so a panel does not offer it.
  const google = useGet(framed ? null : staff.signInOptions(), { stale: 300_000 }).data?.google === true;
  const form = useForm({ email: "", password: "", code: "" }, (v) => ({ email: !isEmail(v.email.trim()) && "Type your work email.", password: !v.password && "Type your password.", code: step === "code" && code(v.code) }));
  const send = useSend(staff.signIn, { done: (s) => client.setQueryData(keyOf(staff.session()), s), failed: (e) => { if (hasCode(e, "code_required")) setStep("code"); } });
  return (
    <Gate kind="Desk" title={step === "code" ? "One more step" : "Sign in"}>
      <form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run({ email: v.email.trim(), password: v.password, ...(step === "code" ? { code: v.code.trim() } : {}) }))}>
        {step === "password" ? <><TextField label="Email" type="email" autoComplete="username" autoFocus {...form.bind("email")} /><PasswordField label="Password" autoComplete="current-password" {...form.bind("password")} /></>
          : <CodeField key="code" recovery label="Code from your authenticator app" autoFocus hint="Lost your phone? Use one of your recovery codes." {...form.bind("code")} />}
        {!hasCode(send.error, "code_required") && <Failure error={send.error} />}
        <Button type="submit" look="primary" wide busy={send.busy}>{step === "code" ? "Confirm" : "Sign in"}</Button>
        {step === "code" && <Button look="quiet" onClick={() => { setStep("password"); send.clear(); }}>Start again</Button>}
      </form>
      {google && step === "password" && <div className={ui.stack}><Or /><GoogleButton start={() => staff.startGoogle(`/desk${pathname === "/" ? "" : pathname}`)} /></div>}
      <p className="small soft">Forgot your password? The shop owner can send you a new invitation.</p>
    </Gate>
  );
}
/** Only a screen of this Desk, so that nothing else can be opened after a sign-in. */
export const deskPath = (to: string): string => /^\/desk\/(?![/\\])/.test(to) ? to.slice(5) : "/";
export function GoogleSignInReturn() {
  const client = useQueryClient(), go = useNavigate();
  return (
    <Gate kind="Desk" title="Sign in with Google">
      <GoogleReturn make={(code, state, two_factor_code) => staff.signInWithGoogle({ code, state, ...(two_factor_code ? { two_factor_code } : {}) })} retry={() => staff.startGoogle("/desk")} back={<BackToSignIn to="/" />}
        done={(x) => { client.setQueryData(keyOf(staff.session()), x.session); void go(deskPath(x.return_to), { replace: true }); }} />
      <p className="small soft">Google only shows who you are. It works for people whom the shop has invited, with the same email address.</p>
    </Gate>
  );
}
export function Invite() {
  const { token = "" } = useParams(), client = useQueryClient(), go = useNavigate();
  const form = useForm({ password: "", again: "" }, (v) => ({ password: v.password.length < 12 && "Use at least 12 letters. A short sentence works well.", again: v.again !== v.password && "The two do not match." }));
  const send = useSend(staff.acceptInvite, { done: (s) => { client.setQueryData(keyOf(staff.session()), s); void go("/security", { replace: true }); } });
  return (
    <Gate kind="Desk" title="Join the shop">
      <p>Choose a password. Next, you connect an authenticator app.</p>
      <form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run(token, v.password))}>
        <PasswordField strength label="New password" autoComplete="new-password" hint="12 letters or more. A short sentence works well." {...form.bind("password")} /><PasswordField label="New password again" autoComplete="new-password" {...form.bind("again")} />
        <Failure error={send.error} /><Button type="submit" look="primary" wide busy={send.busy}>Join the shop</Button>
      </form>
    </Gate>
  );
}
/** Money, exports, staff and keys need a recent sign-in. Asks for the password only when it is needed.
    `again` is for an answer that says so although this device thought otherwise. */
export function useFresh(): { ask: (then: () => void) => void; again: (then: () => void) => void; dialog: ReactNode } {
  const s = useStaff(), client = useQueryClient(), [then, setThen] = useState<(() => void) | null>(null);
  const again = (run: () => void) => setThen(() => run);
  const ask = (run: () => void) => { if (s.fresh_until && Date.parse(s.fresh_until) > Date.now() + 5_000) run(); else again(run); };
  const form = useForm({ password: "", code: "" }, (v) => ({ password: !v.password && "Type your password.", code: s.staff.two_factor && code(v.code) }));
  const send = useSend(staff.freshSignIn, { done: (next) => { client.setQueryData(keyOf(staff.session()), next); form.reset({ password: "", code: "" }); setThen(null); then?.(); } });
  return { ask, again, dialog: then && (
    <Dialog title="Confirm it is you" open onClose={() => { setThen(null); send.clear(); }}>
      <form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run({ password: v.password, ...(v.code ? { code: v.code.trim() } : {}) }))}>
        <p>This touches money, access or personal data. After you confirm, you are not asked again for 10 minutes.</p>
        <PasswordField label="Password" autoComplete="current-password" autoFocus {...form.bind("password")} />
        {s.staff.two_factor && <CodeField recovery label="Code from your authenticator app" {...form.bind("code")} />}
        {Boolean(send.error) && <Note tone="bad">{explain(send.error)}</Note>}
        <Button type="submit" look="primary" busy={send.busy}>Confirm</Button>
      </form>
    </Dialog>
  ) };
}
