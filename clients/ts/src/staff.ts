// SPDX-License-Identifier: Apache-2.0
// Shop staff with a session, or a server with an API key.
import { at, del, get, post, put, unkeyed, upload } from "./client.ts";
import type { Call, List } from "./client.ts";
import type {
  Category, CategoryInput, ComplianceCheck, Customer, DeliveryRules, Extension, FullReview, GoogleSignIn, GoogleSignInInput, HomeSection, Id, Invoice, JournalEntry, JournalSeal, Location, Media, Member, Money, Order,
  OrderState, Organisation, OrganisationPayment, Page, Payment, PaymentDifference, PaymentSettings, PaymentSettingsInput, PriceList, PriceRow, PriceTier, Product, ProductInput, Promotion, Quote, QuoteRequest,
  Return, ReviewReason, ShopInfo, Staff, StaffSession, StockRow, TaxClass, Time, Today, Webhook, WebhookDelivery,
} from "./contract.ts";

type Lines = { variant_id: Id; quantity: number }[];
type HeroInput = Omit<Extract<HomeSection, { type: "hero" }>, "media"> & { media_id: Id | null };
export type HomeInput = HeroInput | Exclude<HomeSection, { type: "hero" }>;
export type ShopSettings = Omit<ShopInfo, "categories" | "theme_css" | "logo" | "home" | "sign_in"> & { logo_id: Id | null; home: HomeInput[]; return_days?: number };
export type ReturnRow = Return & { order_id: Id; order_number: string };
export interface StockLevel { variant_id: Id; location_id: Id; received: number; available: number; held: number; sold: number }
export interface SalesReport { rows: { key: string; label: string; orders: number; units: number; total: Money }[]; total: Money }
/** Invoices less credit notes, so an amount can be below zero. */
export interface GstReport { month: string; rows: { rate_bp: number; taxable: Money; cgst: Money; sgst: Money; igst: Money }[]; taxable: Money; tax: Money }
export interface ImportResult { created: number; updated: number; errors: { line: number; detail: string }[] }
export interface ApiKey { id: Id; label: string; permissions: string[]; created_at: Time; last_four: string }
export interface TryLine { variant_id: Id; sku?: string; quantity: number; unit: Money }
export interface TryInput { lines: TryLine[]; coupon?: string; pincode?: string; shipping?: Money }
export interface TryResult { output: unknown; fuel_used: number; error: string | null }
export type PriceListInput = Omit<PriceList, "id">;
export type PromotionInput = Omit<Promotion, "id" | "uses">;
export type OrganisationInput = Omit<Organisation, "id" | "credit_used">;
export interface Takeout { id: Id; state: "waiting" | "running" | "ready" | "taken" | "failed"; bytes: number; asked_at: Time; changed_at: Time }
export type ExportName = "orders" | "customers" | "products" | "gst";

export const signIn = (body: { email: string; password: string; code?: string }) => unkeyed(post<StaffSession>("/v1/session", body));
export const signInOptions = () => get<{ google: boolean }>("/v1/session/options");
export const startGoogle = (return_to: string) => unkeyed(post<{ url: string }>("/v1/session/google/start", { return_to }));
export const signInWithGoogle = (body: { code: string; state: string; two_factor_code?: string }) => unkeyed(post<{ session: StaffSession; return_to: string }>("/v1/session/google", body));
export const googleSignIn = () => get<GoogleSignIn>("/v1/settings/google-sign-in");
export const saveGoogleSignIn = (body: GoogleSignInInput) => put<GoogleSignIn>("/v1/settings/google-sign-in", body);
export const session = () => get<StaffSession>("/v1/session");
export const signOut = () => del("/v1/session");
export const freshSignIn = (body: { password: string; code?: string }) => unkeyed(post<StaffSession>("/v1/session/fresh", body));
/** `code` is needed when an authenticator is on already. */
export const startTwoFactor = (body: { password: string; code?: string }) => unkeyed(post<{ secret: string; uri: string }>("/v1/session/two-factor", body));
export const confirmTwoFactor = (code: string) => unkeyed(post<{ recovery_codes: string[] }>("/v1/session/two-factor/confirm", { code }));
/** Signs out every other device. */
export const changePassword = (body: { password: string; code?: string; new_password: string }) => unkeyed(post<StaffSession>("/v1/session/password", body));
export const acceptInvite = (token: string, password: string) => unkeyed(post<StaffSession>(at("v1", "invites", token), { password }));

export const today = () => get<Today>("/v1/reports/today");
export const sales = (q: { from: string; to: string; by: "day" | "product" | "category" }) => get<SalesReport>("/v1/reports/sales", q);
export const gst = (month: string) => get<GstReport>("/v1/reports/gst", { month });
export const compliance = () => get<ComplianceCheck[]>("/v1/reports/compliance");
export const exportCsv = (name: ExportName, from: string, to: string) => get<string>(`/v1/exports/${name}.csv`, { from, to });

/** The shop's whole data. A person makes it, not a key, after a fresh sign-in. */
export const takeouts = () => get<Takeout[]>("/v1/takeouts");
export const askTakeout = () => post<{ id: Id }>("/v1/takeouts");
/** Works once: the server deletes the file while it sends it. */
export const downloadTakeout = (id: Id): Call<Blob> => ({ ...unkeyed(post<Blob>(at("v1", "takeouts", id, "download"))), file: true });

export const orders = (q: { state?: OrderState | ""; q?: string; from?: string; to?: string; refused_refunds?: true | undefined; after?: string; limit?: number }) => get<Page<Order>>("/v1/orders", q);
export const order = (id: Id) => get<Order>(at("v1", "orders", id));
export const orderCounts = () => get<Partial<Record<OrderState, number>>>("/v1/orders/counts");
/** Only staff see a note. */
export const addNote = (id: Id, text: string) => post<Order>(at("v1", "orders", id, "notes"), { text });
export const dispatchOrder = (id: Id, body: { carrier: string; tracking: string | null; lines: Lines }) => post<Order>(at("v1", "orders", id, "shipments"), body);
export const deliver = (id: Id, shipment_id: Id) => post<Order>(at("v1", "orders", id, "deliver"), { shipment_id });
export const cancel = (id: Id, reason: string) => post<Order>(at("v1", "orders", id, "cancel"), { reason });
export const refund = (id: Id, body: { amount: Money; reason: string; restock: boolean; payment_id?: Id }) => post<Order>(at("v1", "orders", id, "refunds"), body);
/** An organisation's order on credit needs the bank's reference; cash on delivery has none. */
export const paymentReceived = (id: Id, reference?: string) => post<Order>(at("v1", "orders", id, "payment-received"), reference === undefined ? undefined : { reference });
export const payments = (q: { order_id?: Id; state?: Payment["state"]; after?: string } = {}) => get<Page<Payment>>("/v1/payments", q);
export const paymentDifferences = () => get<PaymentDifference[]>("/v1/payments/differences");
export const ledgerBalances = () => get<{ account: string; balance: Money }[]>("/v1/ledger/balances");
export const invoice = (id: Id) => get<Invoice>(at("v1", "orders", id, "invoice"));
export const creditNotes = (id: Id) => get<Invoice[]>(at("v1", "orders", id, "credit-notes"));
/** For goods that came back without a request, also after the time for returns. */
export const addReturn = (id: Id, body: { lines: Lines; reason: string }) => post<Order>(at("v1", "orders", id, "returns"), body);
export const returns = (state?: string, after?: string) => get<Page<ReturnRow>>("/v1/returns", { state, after });
export const saveReturn = (id: Id, body: { state: Return["state"]; refund?: Money; restock?: boolean }) => put<Return>(at("v1", "returns", id), body);

export const products = (q: { q?: string; state?: string; category?: string; after?: string; limit?: number }) => get<Page<Product>>("/v1/products", q);
export const product = (id: Id) => get<Product>(at("v1", "products", id));
export const createProduct = (body: ProductInput) => post<Product>("/v1/products", body);
export const saveProduct = (id: Id, body: ProductInput) => put<Product>(at("v1", "products", id), body);
export const archiveProduct = (id: Id) => del(at("v1", "products", id));
export const uploadMedia = (file: Blob, alt: string) => upload<Media>("/v1/media", file.type, file, { alt });
export const importProducts = (csv: string, dryRun: boolean) => {
  const call = upload<ImportResult>("/v1/imports/products", "text/csv", csv, { dry_run: dryRun });
  return dryRun ? unkeyed(call) : call;
};
export const taxClasses = () => get<TaxClass[]>("/v1/tax-classes");
export const categories = () => get<Category[]>("/v1/categories");
export const createCategory = (body: CategoryInput) => post<Category>("/v1/categories", body);
export const saveCategory = (id: Id, body: CategoryInput) => put<Category>(at("v1", "categories", id), body);
export const removeCategory = (id: Id) => del(at("v1", "categories", id));

export const locations = () => get<Location[]>("/v1/locations");
export const createLocation = (body: Omit<Location, "id">) => post<Location>("/v1/locations", body);
export const saveLocation = (id: Id, body: Omit<Location, "id">) => put<Location>(at("v1", "locations", id), body);
export const stock = (q: { q?: string; low?: boolean; after?: string }) => get<Page<StockRow>>("/v1/stock", q);
export const receiveStock = (body: { variant_id: Id; location_id: Id; quantity: number }) => post<StockLevel>("/v1/stock/receipts", body);

export const priceLists = () => get<List<PriceList>>("/v1/price-lists");
export const createPriceList = (body: PriceListInput) => post<PriceList>("/v1/price-lists", body);
export const savePriceList = (id: Id, body: PriceListInput) => put<PriceList>(at("v1", "price-lists", id), body);
export const prices = (list: Id, q?: string, after?: string) => get<Page<PriceRow>>(at("v1", "price-lists", list, "prices"), { q, after });
export const setPrice = (list: Id, variant: Id, tiers: PriceTier[]) => put<PriceRow>(at("v1", "price-lists", list, "prices", variant), { tiers });
export const priceHistory = (variant: Id) => get<{ at: Time; unit: Money | null }[]>(at("v1", "variants", variant, "price-history"));
export const promotions = () => get<List<Promotion>>("/v1/promotions");
export const createPromotion = (body: PromotionInput) => post<Promotion>("/v1/promotions", body);
export const savePromotion = (id: Id, body: PromotionInput) => put<Promotion>(at("v1", "promotions", id), body);
export const quote = (body: QuoteRequest) => unkeyed(post<Quote>("/v1/quotes", body));

export const customers = (q?: string, after?: string) => get<Page<Customer>>("/v1/customers", { q, after });
export const customer = (id: Id) => get<Customer>(at("v1", "customers", id));
export const eraseCustomer = (id: Id) => del(at("v1", "customers", id));
export const reviews = (state: string, after?: string) => get<Page<FullReview>>("/v1/reviews", { state, after });
export const saveReview = (id: Id, body: { state: "published" | "rejected"; reason: ReviewReason | null; reply: string | null }) => put<FullReview>(at("v1", "reviews", id), body);

export const organisations = (after?: string) => get<Page<Organisation>>("/v1/organisations", { after });
export const organisation = (id: Id) => get<Organisation>(at("v1", "organisations", id));
export const createOrganisation = (body: OrganisationInput) => post<Organisation>("/v1/organisations", body);
export const saveOrganisation = (id: Id, body: OrganisationInput) => put<Organisation>(at("v1", "organisations", id), body);
export const members = (org: Id) => get<List<Member>>(at("v1", "organisations", org, "members"));
export const addMember = (org: Id, body: { email: string; name: string; role: Member["role"]; order_limit: Money | null }) => post<Member>(at("v1", "organisations", org, "members"), body);
export const removeMember = (org: Id, id: Id) => del(at("v1", "organisations", org, "members", id));
export const recordPayment = (org: Id, body: { amount: Money; reference: string }) => post<Organisation>(at("v1", "organisations", org, "payments"), body);
export const organisationPayments = (org: Id, after?: string) => get<Page<OrganisationPayment>>(at("v1", "organisations", org, "payments"), { after });
export const supplies = (org: Id) => get<{ product_ids: Id[] }>(at("v1", "organisations", org, "supplies"));
export const saveSupplies = (org: Id, product_ids: Id[]) => put<{ product_ids: Id[] }>(at("v1", "organisations", org, "supplies"), { product_ids });
/** Needs a fresh sign-in. */
export const reversePayment = (org: Id, payment: Id, reason: string) => post<Organisation>(at("v1", "organisations", org, "payments", payment, "reverse"), { reason });

export const shopSettings = () => get<ShopSettings>("/v1/settings/shop");
export const saveShopSettings = (body: ShopSettings) => put<ShopSettings>("/v1/settings/shop", body);
/** 404 until somebody saves them. */
export const deliveryRules = () => get<DeliveryRules>("/v1/settings/delivery");
export const saveDeliveryRules = (body: DeliveryRules) => put<DeliveryRules>("/v1/settings/delivery", body);
export const paymentSettings = () => get<PaymentSettings>("/v1/settings/payments");
export const savePaymentSettings = (body: PaymentSettingsInput) => put<PaymentSettings>("/v1/settings/payments", body);
export const staff = () => get<Staff[]>("/v1/staff");
export const inviteStaff = (body: { email: string; name: string; permissions: string[] }) => post<{ staff: Staff; invite_url: string }>("/v1/staff", body);
export const saveStaff = (id: Id, body: { name: string; permissions: string[]; active: boolean }) => put<Staff>(at("v1", "staff", id), body);
/** A new link, also for a person who forgot the password. */
export const newInvite = (id: Id) => post<{ staff: Staff; invite_url: string }>(at("v1", "staff", id, "invite"));
export const apiKeys = () => get<ApiKey[]>("/v1/api-keys");
export const createApiKey = (body: { label: string; permissions: string[] }) => post<{ id: Id; key: string }>("/v1/api-keys", body);
export const removeApiKey = (id: Id) => del(at("v1", "api-keys", id));
export const webhooks = () => get<List<Webhook>>("/v1/webhooks");
export const createWebhook = (body: { url: string; events: string[] }) => post<{ webhook: Webhook; secret: string }>("/v1/webhooks", body);
export const saveWebhook = (id: Id, body: { url: string; events: string[]; active: boolean }) => put<Webhook>(at("v1", "webhooks", id), body);
export const removeWebhook = (id: Id) => del(at("v1", "webhooks", id));
export const testWebhook = (id: Id) => unkeyed(post<{ delivery_id: Id }>(at("v1", "webhooks", id, "test")));
export const webhookDeliveries = (id: Id, after?: string) => get<Page<WebhookDelivery>>(at("v1", "webhooks", id, "deliveries"), { after });
export const extensions = () => get<List<Extension>>("/v1/extensions");
/** It arrives switched off. */
export const uploadExtension = (name: string, hook: Extension["hook"], wasm: Blob, on_error?: Extension["on_error"]) => upload<Extension>("/v1/extensions", "application/wasm", wasm, { name, hook, on_error });
export const saveExtension = (id: Id, body: { active: boolean; on_error?: Extension["on_error"] }) => put<Extension>(at("v1", "extensions", id), body);
export const removeExtension = (id: Id) => del(at("v1", "extensions", id));
export const tryExtension = (id: Id, body: TryInput) => unkeyed(post<TryResult>(at("v1", "extensions", id, "try"), body));
export const embedding = () => get<{ origins: string[] }>("/v1/settings/embedding");
export const saveEmbedding = (origins: string[]) => put<{ origins: string[] }>("/v1/settings/embedding", { origins });
/** Whether the shop believes the addresses that a host vouches for. */
export const hostSignIn = () => get<{ trust_email: boolean }>("/v1/settings/host-sign-in");
export const saveHostSignIn = (trust_email: boolean) => unkeyed(put<{ trust_email: boolean }>("/v1/settings/host-sign-in", { trust_email }));
export const embedToken = (origin: string, scopes: ("catalog" | "cart")[]) => unkeyed(post<{ token: string; expires_at: Time }>("/v1/embed-tokens", { origin, scopes }));
export const journal = (q: { entity_id?: Id; after?: string } = {}) => get<Page<JournalEntry>>("/v1/journal", q);
export const journalKey = () => get<{ algorithm: "Ed25519"; public_key: string }>("/v1/journal/key");
export const seals = (after?: string) => get<Page<JournalSeal>>("/v1/journal/seals", { after });
