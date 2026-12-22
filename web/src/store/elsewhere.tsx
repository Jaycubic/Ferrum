// SPDX-License-Identifier: AGPL-3.0-only
// The server gives each of these addresses its own content policy or its own page. A policy comes
// only with a document, so arriving here by client routing must turn into a real page load.
import { useEffect, type ReactNode } from "react";
import { useLocation } from "react-router";
import { Bones } from "../ui/kit";

const OWN = ["/checkout", "/trade-desk", "/desk", "/operator", "/panel"];
export const ownPage = (path: string): string | null => OWN.find((p) => path === p || path.startsWith(`${p}/`)) ?? null;
const landed = ownPage(window.location.pathname);

/** Loads the address again, once: the new document has then landed on it. */
export function FullLoad({ children }: { children: ReactNode }) {
  const own = ownPage(useLocation().pathname), again = own !== null && own !== landed;
  useEffect(() => { if (again) window.location.reload(); }, [again]);
  return again ? <Bones rows={8} /> : children;
}
