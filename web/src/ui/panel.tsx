// SPDX-License-Identifier: AGPL-3.0-only
// Connects a framed Desk or Trade to the page around it.
import { createContext, use, useEffect, useRef, useState, type ReactNode } from "react";
import { useLocation, useNavigate } from "react-router";
import { firstData, onSignedOut } from "../lib/api";
import { openPanel, originsOf, routeOf, type Panel } from "../lib/panel";
import { followHost } from "../lib/theme";

const Framed = createContext(false);
/** True inside a frame. Razorpay and the test payment page cannot open there. */
export const useFramed = () => use(Framed);
/** A host that keeps sending tokens the server refuses would otherwise turn in a circle. */
const QUIET = 5_000;

export function InPanel({ base, onSession, children }: { base: string; onSession?: ((token: string) => Promise<boolean>) | undefined; children: ReactNode }) {
  const [origins] = useState(() => originsOf(firstData()["panel"])), panel = useRef<Panel | null>(null), go = useNavigate(), { pathname } = useLocation();
  const latest = useRef({ go, onSession });
  useEffect(() => { latest.current = { go, onSession }; });
  useEffect(() => {
    let lastToken = -Infinity, lastRefusal = -Infinity;
    const p = openPanel(origins, (m) => {
      if (m.type === "mode") followHost(m.mode);
      if (m.type === "open") { const to = routeOf(m.path, base); if (to) void latest.current.go(to); }
      if (m.type === "session" && latest.current.onSession) { lastToken = performance.now(); void latest.current.onSession(m.token).then((ok) => {
        if (ok || performance.now() - lastRefusal < QUIET) return;
        lastRefusal = performance.now();
        p.send({ lynerrum: 1, type: "signed_out" });
      }); }
    });
    panel.current = p;
    const off = onSignedOut(() => { if (performance.now() - lastToken > QUIET) p.send({ lynerrum: 1, type: "signed_out" }); });
    p.send({ lynerrum: 1, type: "ready" });
    const root = document.getElementById("root");
    let height = 0;
    const watch = new ResizeObserver(() => { const h = Math.ceil(root?.getBoundingClientRect().height ?? 0); if (h && h !== height) { height = h; p.send({ lynerrum: 1, type: "resize", height: h }); } });
    if (root) watch.observe(root);
    return () => { off(); watch.disconnect(); p.stop(); panel.current = null; };
  }, [base, origins]);
  // The path only: a query can hold what a person searched for, and an invitation's path is a secret.
  useEffect(() => { if (!pathname.startsWith("/invite/")) panel.current?.send({ lynerrum: 1, type: "navigate", path: base + (pathname === "/" ? "" : pathname) }); }, [base, pathname]);
  return <Framed value>{children}</Framed>;
}
