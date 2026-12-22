// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react";
import { useSearchParams } from "react-router";
import { useDebounced } from "../ui/kit";

/** Filters live in the address, so a list can be shared and the back button works. */
export function useFilters() {
  const [params, setParams] = useSearchParams(), q = params.get("q") ?? "";
  const [text, type] = useState(q), slow = useDebounced(text, 250);
  const set = (next: Record<string, string>) => {
    if (next["q"] === "") type("");
    setParams((old) => { const p = new URLSearchParams(old); for (const [k, v] of Object.entries(next)) if (v) p.set(k, v); else p.delete(k); return p; }, { replace: true });
  };
  useEffect(() => { setParams((old) => { if ((old.get("q") ?? "") === slow.trim()) return old; const p = new URLSearchParams(old); if (slow.trim()) p.set("q", slow.trim()); else p.delete("q"); return p; }, { replace: true }); }, [slow, setParams]);
  return { get: (name: string) => params.get(name) ?? "", any: (names: string[]) => names.some((n) => params.get(n)), set, text, type };
}
