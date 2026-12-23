// SPDX-License-Identifier: Apache-2.0
// The platform operator. These routes never show a tenant's orders, customers or products.
import { at, del, get, post, put, unkeyed } from "./client.ts";
import type { Id, Money, Page, Plan as BasePlan, Tenant as BaseTenant, Time } from "./contract.ts";

export type LimitName = "products" | "staff" | "orders_per_month" | "storage_bytes" | "api_requests_per_day";
/** Null, or left out, is no limit. */
export type Limits = Partial<Record<LimitName, number | null>>;
export interface Plan extends Omit<BasePlan, "limits"> { monthly: Money; limits: Limits }
export interface Tenant extends BaseTenant {
  usage: BaseTenant["usage"] & { api_requests_today: number };
  /** When a closing shop is deleted for good. */
  delete_after: Time | null;
  /** Asked for, but not proved yet. Null in lists. */
  pending_domains: string[] | null;
}
/** `verified` once the shop answers there. Until then a TXT record must prove who owns the name. */
export interface DomainClaim { host: string; verified: boolean; txt_name: string; txt_value: string }
export interface TrailLine { id: number; at: Time; operator_id: Id | null; action: string; tenant_id: Id | null; detail: unknown }
export interface Health {
  database_ms: number; worker_seen_at: Time | null; worker_round_ms: number | null;
  queue_depth: number; queues: { events: number; webhooks: number; mails: number };
  failed_jobs: number; tenants: { tenant_id: Id; errors: number; failed_jobs: number }[]; version: string;
}

export const signIn = (body: { email: string; password: string; code: string }) => unkeyed(post<unknown>("/console/session", body));
export const acceptInvite = (token: string, password: string) => unkeyed(post<{ secret: string; uri: string }>(at("console", "invites", token), { password }));
export const confirmInvite = (token: string, code: string) => unkeyed(post<void>(at("console", "invites", token, "confirm"), { code }));
export const session = () => get<{ id?: Id; email?: string }>("/console/session");
export const signOut = () => del("/console/session");
export const tenants = (q?: string, after?: string) => get<Page<Tenant>>("/console/tenants", { q, after });
export const tenant = (id: Id) => get<Tenant>(at("console", "tenants", id));
export const createTenant = (body: { slug: string; name: string; plan: string; owner_email: string; host: string }) => post<{ tenant: Tenant; invite_url: string }>("/console/tenants", body);
export const saveTenant = (id: Id, body: { name: string; plan: string; state: Tenant["state"] }) => put<Tenant>(at("console", "tenants", id), body);
/** Ask again when the TXT record is there. */
export const addDomain = (id: Id, host: string) => post<DomainClaim>(at("console", "tenants", id, "domains"), { host });
export const removeDomain = (id: Id, host: string) => del(at("console", "tenants", id, "domains", host));
export const plans = () => get<Plan[]>("/console/plans");
export const savePlan = (plan: Plan) => put<Plan>(at("console", "plans", plan.code), plan);
export const trail = (tenant_id?: Id, after?: string) => get<Page<TrailLine>>("/console/trail", { tenant_id, after });
export const health = () => get<Health>("/console/health");
export const signUp = (body: { shop_name: string; slug: string; email: string }) => post<unknown>("/console/signup", body);
