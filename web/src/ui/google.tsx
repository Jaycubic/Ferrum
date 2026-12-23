// SPDX-License-Identifier: AGPL-3.0-only
// "Continue with Google", and the page that Google sends the browser back to.
import type { Call } from "@lynerrum/client";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { useSearchParams } from "react-router";
import { useSend } from "../lib/api";
import { hasCode } from "../lib/problem";
import { Button, ButtonLink, CodeField, cx, Failure, Note, ui, useForm } from "./kit";

/** Google's own mark, in its own colours. Its rules allow no other. */
const GoogleMark = () => (
  <svg width="18" height="18" viewBox="0 0 48 48" aria-hidden="true" focusable="false">
    <path fill="#EA4335" d="M24 9.5c3.54 0 6.71 1.22 9.21 3.6l6.85-6.85C35.9 2.38 30.47 0 24 0 14.62 0 6.51 5.38 2.56 13.22l7.98 6.19C12.43 13.72 17.74 9.5 24 9.5z" />
    <path fill="#4285F4" d="M46.98 24.55c0-1.57-.15-3.09-.38-4.55H24v9.02h12.94c-.58 2.96-2.26 5.48-4.78 7.18l7.73 6c4.51-4.18 7.09-10.36 7.09-17.65z" />
    <path fill="#FBBC05" d="M10.53 28.59c-.48-1.45-.76-2.99-.76-4.59s.27-3.14.76-4.59l-7.98-6.19C.92 16.46 0 20.12 0 24c0 3.88.92 7.54 2.56 10.78l7.97-6.19z" />
    <path fill="#34A853" d="M24 48c6.48 0 11.93-2.13 15.89-5.81l-7.73-6c-2.15 1.45-4.92 2.3-8.16 2.3-6.26 0-11.57-4.22-13.47-9.91l-7.98 6.19C6.51 42.62 14.62 48 24 48z" />
  </svg>
);
export function GoogleButton({ start }: { start: () => Call<{ url: string }> }) {
  const [leaving, setLeaving] = useState(false);
  const send = useSend(start, { done: ({ url }) => { setLeaving(true); window.location.assign(url); } });
  return <><Button className={ui.google} wide busy={send.busy || leaving} onClick={() => void send.run()}>{!send.busy && !leaving && <GoogleMark />}Continue with Google</Button><Failure error={send.error} /></>;
}
export const Or = () => <p className={ui.or}><span>or</span></p>;

/** `mailed`: the code that is asked for comes by email, not from an authenticator app.
    Sends what Google gave back, once. The address loses it at once, so it stays in no history. */
export function GoogleReturn<T>({ make, done, retry, back, mailed = false }: { mailed?: boolean; make: (code: string, state: string, extra?: string) => Call<T>; done: (answer: T) => void; retry: () => Call<{ url: string }>; back: ReactNode }) {
  const [params, setParams] = useSearchParams(), [given] = useState(() => ({ code: params.get("code") ?? "", state: params.get("state") ?? "", refused: params.has("error") }));
  const sent = useRef(false), send = useSend(make, { done }), { run } = send, whole = Boolean(given.code && given.state) && !given.refused;
  const form = useForm({ code: "" }, (v) => ({ code: !/^[a-z0-9-]{6,24}$/i.test(v.code) && (mailed ? "The code has 6 digits." : "Type the 6 digits, or a recovery code.") }));
  useEffect(() => {
    if (sent.current) return;
    sent.current = true; setParams({}, { replace: true });
    if (whole) void run(given.code, given.state);
  }, [given, whole, run, setParams]);
  const [asked, setAsked] = useState(false);
  if (!asked && hasCode(send.error, "code_required")) setAsked(true);
  if (asked && !(send.error && !hasCode(send.error, "code_required") && !hasCode(send.error, "wrong_code"))) return (
    <form className={ui.stack} noValidate onSubmit={form.submit((v) => void run(given.code, given.state, v.code))}>
      <p>{mailed ? "One time only, we check that the email address is yours. A code is on its way to the address of your Google account." : "Google knows you. This account also asks for a code."}</p>
      {mailed ? <CodeField label="Code" autoFocus {...form.bind("code")} /> : <CodeField recovery label="Code from your authenticator app" autoFocus hint="Lost your phone? Use one of your recovery codes." {...form.bind("code")} />}
      {hasCode(send.error, "wrong_code") && <Failure error={send.error} />}
      <Button type="submit" look="primary" busy={send.busy}>Confirm</Button>{mailed && <Button look="quiet" disabled={send.busy} onClick={() => { form.reset({ code: "" }); void run(given.code, given.state); }}>Send another code</Button>}{back}
    </form>
  );
  if (whole && !send.error) return <p className={cx(ui.row, ui.waiting)} role="status"><i className={ui.spin} aria-hidden="true" />Checking with Google</p>;
  return (
    <div className={ui.stack}>
      {given.refused ? <Note tone="wait">You stopped at Google, so nothing changed here.</Note> : !whole ? <Note tone="bad">This address only works when Google sends you to it. Start again below.</Note> : <Failure error={send.error} />}
      <GoogleButton start={retry} />{back}
    </div>
  );
}
export const BackToSignIn = ({ to }: { to: string }) => <ButtonLink look="quiet" to={to}>Sign in another way</ButtonLink>;
