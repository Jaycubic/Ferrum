// SPDX-License-Identifier: AGPL-3.0-only
import { QueryClientProvider } from "@tanstack/react-query";
import { Component, StrictMode, useEffect, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, useLocation } from "react-router";
import { queries, seed } from "./lib/api";
import { framed } from "./lib/panel";
import { watchMode } from "./lib/theme";
import { Button, Empty, ToastHost } from "./ui/kit";
import { InPanel } from "./ui/panel";
import "./ui/base.css";

/** Catches a broken screen, so the person can get back to work. */
export class Boundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  override state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  override render() {
    if (!this.state.failed) return this.props.children;
    return <main><Empty title="This page stopped working" action={<Button look="primary" onClick={() => window.location.reload()}>Reload the page</Button>}>Nothing you sent is lost. Reload to continue.</Empty></main>;
  }
}
/** After an update the old files are gone. Reload once to get the new ones, but never in a loop. */
function reloadAfterUpdate(): void {
  window.addEventListener("vite:preloadError", (event) => {
    const key = "lynerrum-reloaded";
    try {
      if (Date.now() - Number(sessionStorage.getItem(key) ?? 0) < 30_000) return;
      sessionStorage.setItem(key, String(Date.now()));
    } catch { return; }
    event.preventDefault();
    window.location.reload();
  });
}
/** New page: start at the top, and move the reader's focus there too. */
function Arrive() {
  const { pathname, hash } = useLocation();
  useEffect(() => {
    if (hash) { document.getElementById(hash.slice(1))?.scrollIntoView(); return; }
    window.scrollTo(0, 0);
    const main = document.querySelector<HTMLElement>("main");
    if (main && document.activeElement && document.activeElement !== document.body) { main.tabIndex = -1; main.style.outline = "none"; main.focus({ preventScroll: true }); }
  }, [pathname, hash]);
  return null;
}
export function mount(app: ReactNode, basename: string, onSession?: (token: string) => Promise<boolean>): void {
  const root = document.getElementById("root");
  if (!root) return;
  reloadAfterUpdate();
  watchMode();
  seed();
  const inside = framed(basename);
  if (inside) document.documentElement.dataset["panel"] = "";
  createRoot(root).render(
    // Without transitions a slow page shows its skeleton at once, instead of the old page.
    <StrictMode><QueryClientProvider client={queries}><BrowserRouter basename={basename} useTransitions={false}><ToastHost><Boundary><Arrive />{inside ? <InPanel base={basename} onSession={onSession}>{app}</InPanel> : app}</Boundary></ToastHost></BrowserRouter></QueryClientProvider></StrictMode>,
  );
}
