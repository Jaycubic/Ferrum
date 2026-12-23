// SPDX-License-Identifier: AGPL-3.0-only
import { Lynerrum, itemsOf, ProblemError, type Call, type List, type Page } from "@lynerrum/client";
import { QueryCache, QueryClient, useInfiniteQuery, useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";
import { useCallback, useEffect, useRef, useState } from "react";

export const api = new Lynerrum();
const signedOut = new Set<() => void>();
/** Runs when any read says the session has ended. */
export function onSignedOut(run: () => void): () => void { signedOut.add(run); return () => signedOut.delete(run); }
export const saySignedOut = (): void => { for (const run of signedOut) run(); };

export const queries = new QueryClient({
  queryCache: new QueryCache({ onError: (error) => { if (error instanceof ProblemError && error.status === 401) saySignedOut(); } }),
  // The client already retries what is safe to retry.
  defaultOptions: { queries: { retry: false, staleTime: 30_000 } },
});

export const keyOf = (call: Call<unknown>) => [call.path, call.query ?? {}, ...(call.body === undefined ? [] : [call.body])] as const;
export function useGet<T>(call: Call<T> | null, options: { stale?: number; keep?: boolean; every?: number; initial?: T } = {}): UseQueryResult<T, Error> {
  return useQuery<T, Error, T>({
    queryKey: call ? keyOf(call) : ["none"],
    queryFn: ({ signal }) => call ? api.send(call, { signal }) : Promise.reject(new Error("no call")),
    enabled: call !== null,
    ...(options.stale !== undefined ? { staleTime: options.stale } : {}),
    ...(options.every ? { refetchInterval: options.every } : {}),
    ...(options.keep ? { placeholderData: (old: T | undefined) => old } : {}),
    ...(options.initial !== undefined ? { initialData: options.initial } : {}),
  } as Parameters<typeof useQuery<T, Error, T>>[0]);
}

export interface ListState<T> { items: readonly T[]; loading: boolean; error: Error | null; more: (() => void) | null; loadingMore: boolean; retry: () => void }
/** A list that arrives whole or in pages. */
export function useList<T>(call: Call<Page<T>> | Call<List<T>> | null): ListState<T> {
  const list = call as Call<List<T>> | null;
  const q = useInfiniteQuery({
    queryKey: list ? [...keyOf(list), "list"] : ["none", "list"],
    queryFn: ({ signal, pageParam }) => list
      ? api.send({ ...list, query: { ...list.query, ...(pageParam ? { after: pageParam } : {}) } }, { signal })
      : Promise.reject(new Error("no call")),
    initialPageParam: "",
    getNextPageParam: (last) => ("items" in last ? last.next ?? undefined : undefined),
    enabled: list !== null,
    placeholderData: (old) => old,
  });
  return {
    items: q.data?.pages.flatMap((p) => [...itemsOf(p)]) ?? [], loading: q.isPending && list !== null, error: q.isError && !q.data ? q.error : null,
    more: q.hasNextPage ? () => void q.fetchNextPage() : null, loadingMore: q.isFetchingNextPage, retry: () => void q.refetch(),
  };
}

export interface Send<A extends unknown[], T> { run: (...args: A) => Promise<T | undefined>; busy: boolean; error: unknown; clear: () => void }
/** One button. Pressing it twice sends once; pressing it again after a lost answer repeats
    the same action, not a second one. `again` gets the action back when the server wants a
    newer sign-in first. */
export function useSend<A extends unknown[], T>(make: (...args: A) => Call<T>, options: { refresh?: string[]; done?: (answer: T, ...args: A) => void; failed?: (error: unknown) => void; again?: (repeat: () => void) => void } = {}): Send<A, T> {
  const client = useQueryClient();
  const latest = useRef({ make, options });
  useEffect(() => { latest.current = { make, options }; });
  const [action] = useState(() => api.action((...args: A) => latest.current.make(...args)));
  const active = useRef(false), self = useRef<(...args: A) => Promise<unknown>>(() => Promise.resolve());
  const [state, setState] = useState<{ busy: boolean; error: unknown }>({ busy: false, error: null });
  const run = useCallback(async (...args: A) => {
    if (active.current) return undefined;
    active.current = true;
    setState({ busy: true, error: null });
    try {
      const answer = await action(...args);
      const { refresh = [], done } = latest.current.options;
      for (const prefix of refresh) void client.invalidateQueries({ predicate: (q) => String(q.queryKey[0]).startsWith(prefix) });
      setState({ busy: false, error: null });
      done?.(answer, ...args);
      return answer;
    } catch (error) {
      const { again } = latest.current.options;
      if (again && error instanceof ProblemError && error.code === "fresh_sign_in_required") {
        setState({ busy: false, error: null });
        again(() => void self.current(...args));
        return undefined;
      }
      setState({ busy: false, error });
      latest.current.options.failed?.(error);
      return undefined;
    } finally { active.current = false; }
  }, [action, client]);
  useEffect(() => { self.current = run; }, [run]);
  const clear = useCallback(() => setState({ busy: false, error: null }), []);
  return { run, ...state, clear };
}

/** What the server wrote into the page, so the first screen needs no request. */
export function firstData(): Record<string, unknown> {
  const text = document.getElementById("lynerrum-data")?.textContent;
  if (!text) return {};
  try { return JSON.parse(text) as Record<string, unknown>; } catch { return {}; }
}
export function seed(): void {
  for (const [url, value] of Object.entries(firstData())) {
    if (!url.startsWith("/")) continue;
    const [path = "", search = ""] = url.split("?");
    queries.setQueryData([path, Object.fromEntries(new URLSearchParams(search))], value);
  }
}
