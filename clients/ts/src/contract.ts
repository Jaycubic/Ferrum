// SPDX-License-Identifier: Apache-2.0
// The shapes that travel between Lynerrum's server and its clients. Rust handlers and
// the web interface are both built from this file. Change it here first.
//
// Rules for every route:
// - Ids are UUIDs. Times are RFC 3339 in UTC. Dates are YYYY-MM-DD.
// - Money is whole minor units: { amount: 129900, currency: "INR" } is ₹1,299.00.
// - Percentages are basis points: 1800 is 18%.
// - Lists take ?limit= (1 to 100, default 50) and ?after=<cursor>, and answer Page<T>.
// - Every POST, PUT and PATCH that creates or changes something needs an
//   Idempotency-Key header, unless its comment says otherwise. DELETE needs none.
// - POST that creates answers 201. Other success answers 200, or 204 with no body.
// - Errors are Problem, as application/problem+json.
// - Unknown fields in a request are refused.
//
// Who may call:
//   /v1/*       API key (Bearer) or a staff session cookie, with the named permission
//   /shop/*     anyone, for the shop at this host; a customer session adds more
//   /trade/*    a customer session that belongs to an organisation
//   /console/*  an operator session

export type Id = string;
export type Time = string;
export interface Money { amount: number; currency: string }
export interface Page<T> { items: T[]; next: string | null }

export interface Problem {
  title: string; status: number; code: string; detail: string;
  request_id: Id; variant_id?: Id; location_id?: Id;
  /** Only with `price_changed`: what the order costs now. */
  quote?: Quote;
}

// ---------------------------------------------------------------- catalogue

export interface Category { id: Id; parent_id: Id | null; name: string; slug: string; position: number }

/** Text is blocks, never HTML. */
export type Block =
  | { type: "paragraph"; text: string }
  | { type: "heading"; text: string }
  | { type: "list"; items: string[] };

/** `url` is `/media/{id}-{width}.jpg` or `.webp`. Put 320, 640 or 1280 for the width to get a smaller file. */
export interface Media { id: Id; url: string; alt: string; width: number; height: number }

export interface Variant {
  id: Id; sku: string; title: string;
  /** For example { "Size": "M", "Colour": "Blue" } */
  options: Record<string, string>;
  barcode: string | null; weight_grams: number | null;
  /** Orders are multiples of this. */
  pack_size: number;
  active: boolean;
}

export interface Product {
  id: Id; slug: string; title: string; brand: string | null;
  description: Block[]; category_ids: Id[];
  /** Shown as a table: [["Material", "Cotton"]] */
  attributes: [string, string][];
  media: Media[]; variants: Variant[];
  state: "draft" | "active" | "archived";
  /** Indian legal details shown on the product page. */
  hsn: string | null; tax_class: string; country_of_origin: string | null; maker: string | null;
  updated_at: Time;
}
// GET    /v1/products?q=&state=&category=        catalog:read   Page<Product>
// POST   /v1/products                            catalog:write  ProductInput -> Product
// GET    /v1/products/{id}                       catalog:read   Product
// PUT    /v1/products/{id}                       catalog:write  ProductInput -> Product
// DELETE /v1/products/{id}                       catalog:write  archives it, 204
// GET    /v1/categories                          catalog:read   Category[]
// POST   /v1/categories, PUT /v1/categories/{id} catalog:write  CategoryInput -> Category
// DELETE /v1/categories/{id}                     catalog:write  204; 409 if it has children
// POST   /v1/media   raw image body, ?alt=       catalog:write  Media  (PNG, JPEG or WebP; re-encoded)
// GET    /media/{name}                           public at the shop's address, immutable
// GET    /v1/tax-classes                         prices:read    TaxClass[]   what `tax_class` can be
export interface TaxClass { code: string; name: string }
export type VariantInput = Omit<Variant, "id"> & { id?: Id };
export type ProductInput = Omit<Product, "id" | "updated_at" | "media" | "variants"> & { media_ids: Id[]; variants: VariantInput[] };
export type CategoryInput = Omit<Category, "id">;

// ---------------------------------------------------------------- places

export interface Location { id: Id; name: string; pincode: string; state_code: string; active: boolean }
// GET /v1/locations  stock:read  Location[];  POST /v1/locations, PUT /v1/locations/{id}  stock:write
// GET /v1/stock?q=&low=  stock:read  Page<StockRow>   low=true is 5 or fewer available; a number sets another limit
export interface StockRow { variant_id: Id; sku: string; title: string; location_id: Id; location: string; available: number; held: number; sold: number }

// ---------------------------------------------------------------- prices

export interface PriceList {
  id: Id; name: string; currency: string;
  /** "base" is the one list every shop has. */
  kind: "base" | "contract";
  tax_inclusive: boolean; active: boolean;
}
export interface PriceTier { min_quantity: number; unit: Money }
export interface PriceRow { variant_id: Id; sku: string; title: string; tiers: PriceTier[] }
export interface Promotion {
  id: Id; name: string; code: string | null;
  kind: "percent" | "amount"; percent_bp: number | null; amount: Money | null;
  min_total: Money | null; category_ids: Id[]; product_ids: Id[];
  starts_at: Time; ends_at: Time | null; max_uses: number | null; uses: number; active: boolean;
}
// GET/POST /v1/price-lists, PUT /v1/price-lists/{id}                  prices:read / prices:write
// GET  /v1/price-lists/{id}/prices?q=                                 prices:read   Page<PriceRow>
// PUT  /v1/price-lists/{id}/prices/{variant_id}  { tiers }            prices:write  PriceRow
// GET  /v1/variants/{id}/price-history                                prices:read   { at: Time, unit: Money | null }[]   newest first; null when it was taken off the list
// GET/POST /v1/promotions, PUT /v1/promotions/{id}                    prices:read / prices:write

/** One step that led to the total. The steps add up to the total exactly. */
export interface QuoteStep {
  kind: "base" | "contract" | "tier" | "promotion" | "coupon" | "extension" | "shipping" | "tax" | "rounding";
  /** Null for a step that concerns the whole order. */
  variant_id: Id | null;
  label: string; amount: Money;
}
export interface QuoteLine {
  variant_id: Id; sku: string; title: string; quantity: number;
  unit: Money;
  /** Lowest unit price of the 30 days before the present price began. Null when there is no honest one. */
  lowest_30_days: Money | null;
  /** After this line's part of all discounts. Without tax when the prices are. */
  total: Money; tax_rate_bp: number; tax: Money;
}
export interface Quote {
  id: Id; lines: QuoteLine[]; steps: QuoteStep[];
  subtotal: Money; discount: Money; shipping: Money; tax: Money; total: Money;
  /** Taxes are already inside the prices. */
  tax_inclusive: boolean;
  /** The part of `tax` that is on delivery. */
  shipping_tax_rate_bp: number; shipping_tax: Money;
  /** Every promotion that lowered this quote, the coupon's too. */
  promotion_ids: Id[];
  coupon: string | null; created_at: Time; expires_at: Time;
  /** Ed25519 over the canonical JSON of this object without `signature`, base64url. */
  signature: string;
}
export interface QuoteRequest { lines: { variant_id: Id; quantity: number }[]; coupon?: string; pincode?: string }
// POST /v1/quotes      prices:read   QuoteRequest -> Quote   (no Idempotency-Key); with a coupon it counts towards the coupon limit of the address (429)
// GET  /shop/quote-key               { algorithm: "Ed25519", public_key: string }

// ---------------------------------------------------------------- shop, for anyone

export interface Theme { accent: string; font: "anek" | "system" | "serif"; radius: number; mode: "auto" | "light" | "dark"; density: "comfortable" | "compact" }
export interface ShopInfo {
  name: string; tagline: string | null; logo: Media | null; currency: string; locale: string; theme: Theme;
  /** Ready CSS variables, already checked for contrast. */
  theme_css: { light: Record<string, string>; dark: Record<string, string> };
  categories: Category[];
  legal: { business_name: string; address: string; gstin: string | null; support_email: string; support_phone: string; grievance_officer: string };
  payment_methods: PaymentMethod[];
  home: HomeSection[];
  /** Ways to sign in besides the code by email. */
  sign_in: { google: boolean };
}
export type HomeSection =
  | { type: "hero"; title: string; text: string; media: Media | null; link: string; link_label: string }
  | { type: "products"; title: string; category_id: Id | null; limit: number }
  | { type: "categories"; title: string }
  | { type: "text"; blocks: Block[] };
// GET /shop/info   ShopInfo
// GET /v1/settings/shop  settings:read, PUT /v1/settings/shop  settings:write, fresh sign-in
//     ShopSettings = Omit<ShopInfo, "categories" | "theme_css" | "logo" | "home" | "sign_in"> & { logo_id: Id | null, home: HomeSection with media_id for media,
//         return_days?: number }   how long after delivery a buyer may ask for a return, 0 to 90, 7 unless set
//     A shop nobody has set up answers with neutral defaults. Text that claims a discount, low stock or a
//     fast delivery is refused with 422 `claim_without_evidence`: Lynerrum shows those itself, from data.
// GET /v1/settings/delivery  settings:read (404 until saved), PUT /v1/settings/delivery  settings:write
export interface DeliveryRules {
  /** GST code of the state goods leave from, such as "27". */
  origin_state: string;
  zones: DeliveryZone[];
}
export interface DeliveryZone {
  /** First digits of the pincodes. The longest that fits decides; "" is everywhere else. */
  prefixes: string[];
  min_days: number; max_days: number; cost: Money;
  /** Delivery is free when the goods cost this much or more. */
  free_above: Money | null;
  cash_on_delivery: boolean;
}

export interface ProductCard {
  id: Id; slug: string; title: string; brand: string | null; image: Media | null;
  from: Money; lowest_30_days: Money | null; in_stock: boolean;
  rating: { average_tenths: number; count: number } | null;
}
export interface SearchResult extends Page<ProductCard> {
  total: number;
  facets: { name: string; values: { value: string; count: number }[] }[];
}
// GET /shop/products?q=&category=<slug>&brand=&min=&max=&in_stock=&attr=Name:Value (repeatable)&sort=relevance|price|-price|new
//       SearchResult   min and max are minor units; the facet of brands is called "brand" and attr=brand:Name works too
export interface ShopVariant extends Variant { price: Money; lowest_30_days: Money | null; tiers: PriceTier[]; stock: { available: number; counted_at: Time } }
export interface ShopProduct extends Omit<Product, "variants" | "state"> { variants: ShopVariant[]; rating: ProductCard["rating"]; related: ProductCard[] }
// GET /shop/products/{slug}   ShopProduct
// GET /shop/delivery?pincode= DeliveryPromise | 404 when it cannot be delivered
export interface DeliveryPromise { pincode: string; earliest: string; latest: string; cost: Money; free_above: Money | null; cash_on_delivery: boolean; source: string }

export interface Review { id: Id; rating: number; title: string; text: string; author: string; verified_purchase: boolean; created_at: Time; reply: string | null }
export type ReviewReason = "off_topic" | "personal_data" | "abusive" | "spam" | "unlawful"
/** For the writer and the staff. `reason` says why a review is hidden. */
export interface FullReview extends Review { product_id: Id; state: "pending" | "published" | "rejected"; reason: ReviewReason | null }
// GET /shop/products/{slug}/reviews  Page<Review>;  POST (customer session) { rating, title, text } -> FullReview, only for buyers:
//   403 `not_delivered`, 409 `already_reviewed`.  GET /shop/me/reviews  FullReview[]
//   All of it is plain text. Never put it into a page as HTML.
// GET /v1/reviews?state=pending  orders:read;  PUT /v1/reviews/{id} { state: "published" | "rejected", reason: ReviewReason | null, reply } orders:write

// ---------------------------------------------------------------- cart and checkout

export interface Cart { id: Id; quote: Quote | null; lines: CartLine[]; coupon: string | null; pincode: string | null; problems: CartProblem[] }
export interface CartLine { variant_id: Id; product_slug: string; title: string; variant_title: string; sku: string; image: Media | null; quantity: number; pack_size: number; available: number }
export interface CartProblem { variant_id: Id | null; code: "out_of_stock" | "less_stock" | "not_sold" | "pack_size" | "coupon_not_valid" | "rules_busy"; detail: string }
// `rules_busy`: the shop's own offers are missing from the quote for a moment. The cart can be ordered.
// The cart belongs to an HttpOnly cookie. No Idempotency-Key: each call sets a state.
// GET    /shop/cart                          Cart
// PUT    /shop/cart/lines/{variant_id}       { quantity }  0 removes  -> Cart
// PUT    /shop/cart/coupon                   { code: string | null }  -> Cart
// PUT    /shop/cart/pincode                  { pincode: string | null }  -> Cart   with it the quote has the delivery cost

export type PaymentMethod = "test" | "razorpay" | "cod" | "credit";
/** `state_code` is a GST state that the pincode can be in (422 otherwise). It decides between IGST and CGST with SGST. */
export interface Address { name: string; phone: string; line1: string; line2: string | null; city: string; state_code: string; pincode: string }
export interface CheckoutRequest {
  email: string; shipping: Address; billing: Address | null; gstin: string | null;
  payment_method: PaymentMethod;
  /** The total the buyer saw. If it has risen, the answer is 409 `price_changed`. */
  expected_total: Money;
  po_number?: string;
  /** The signed quote the buyer saw. With it the order costs exactly that, or the answer is `price_changed`. */
  quote?: Quote;
}
// The Problem `price_changed` also has `quote`: Quote, what the order costs now.
export interface CheckoutResult { order: Order; next: NextStep }
/** What the browser must do next. */
export type NextStep =
  | { type: "done" }
  | { type: "redirect"; url: string }
  | { type: "razorpay"; payment_id: Id; key_id: string; gateway_order_id: string; amount: Money }
  | { type: "approval" };
// POST /shop/checkout                                CheckoutRequest -> CheckoutResult
//       503 `gateway_unavailable`: the order is placed. Repeat with the same Idempotency-Key to pay.
// GET  /shop/orders/{number}?token=                  Order   (the token is in the receipt link)
// POST /shop/orders/{number}/returns?token=          { lines: {variant_id, quantity}[], reason } -> Return
// POST /shop/orders/{number}/cancel?token=           Order   (before dispatch)
// GET  /shop/orders/{number}/invoice?token=          Invoice   409 `no_invoice` until the order is paid or accepted
// GET  /shop/orders/{number}/credit-notes?token=     Invoice[]
//       The signed-in customer needs no token for their own orders.
// POST /shop/test-payments/{payment_id}  { outcome: "paid" | "failed" } -> PaymentResult   test gateway only (no Idempotency-Key)
// POST /shop/payments/{payment_id}/razorpay  { gateway_payment_id, signature } -> PaymentResult   what Razorpay's window gave (no Idempotency-Key)
export interface PaymentResult { payment_id: Id; state: Payment["state"] }
// POST /hooks/razorpay/{tenant_id}                   signed by the gateway; answers 200, 400, or 503 to be sent again

export type OrderState = "awaiting_approval" | "payment_pending" | "paid" | "fulfilling" | "completed" | "expired" | "cancelled" | "refunded";
export interface OrderLine { variant_id: Id; sku: string; title: string; hsn: string | null; quantity: number; unit: Money; total: Money; tax: Money; tax_rate_bp: number; dispatched: number; returned: number }
export interface Order {
  id: Id; number: string; state: OrderState; placed_at: Time;
  lines: OrderLine[]; steps: QuoteStep[];
  subtotal: Money; discount: Money; shipping_cost: Money; tax: Money; total: Money; refunded: Money;
  payment_method: PaymentMethod; payment_state: "none" | "pending" | "paid" | "failed" | "partly_refunded" | "refunded";
  email: string; shipping: Address; billing: Address | null; gstin: string | null; po_number: string | null;
  organisation: { id: Id; name: string } | null;
  shipments: Shipment[]; returns: Return[];
  /** Refunds that the gateway refused and nobody asked for again: ask with POST .../refunds and this `payment_id`. Always empty for a buyer. */
  refused_refunds: { payment_id: Id; amount: Money }[];
  events: { at: Time; text: string; actor: string }[];
  /** Present only in the answer to the buyer who placed it. */
  token?: string;
}
export interface Shipment { id: Id; carrier: string; tracking: string | null; lines: { variant_id: Id; quantity: number }[]; dispatched_at: Time; delivered_at: Time | null }
export interface Return { id: Id; state: "requested" | "approved" | "received" | "refunded" | "rejected"; reason: string; lines: { variant_id: Id; quantity: number }[]; refund: Money | null; created_at: Time }
/** A tax invoice, or a credit note: then `refers_to` is the number of the invoice it corrects. */
export interface Invoice {
  kind: "invoice" | "credit_note"; refers_to: string | null;
  number: string; date: string; order_number: string;
  seller: ShopInfo["legal"] & { state_code: string }; buyer: { name: string; address: Address; gstin: string | null };
  place_of_supply: string;
  lines: { description: string; hsn: string | null; quantity: number; taxable: Money; rate_bp: number; cgst: Money; sgst: Money; igst: Money; total: Money }[];
  taxable: Money; cgst: Money; sgst: Money; igst: Money; total: Money;
}
// GET  /v1/orders?state=&q=&from=&to=&refused_refunds=true   orders:read    Page<Order>
//       `q` is the beginning of a number or a whole email. `from` and `to` are times, such as 2026-12-22T00:00:00Z; `to` itself is not in it.
//       Without customers:read or orders:write the buyer's name, address and email are empty.
// GET  /v1/orders/counts                             orders:read    Record<OrderState, number>
// GET  /v1/orders/{id}                               orders:read    Order
// POST /v1/orders/{id}/shipments  { carrier, tracking, lines }       orders:write   Order
// POST /v1/orders/{id}/deliver    { shipment_id }                    orders:write   Order
// POST /v1/orders/{id}/cancel     { reason }                         orders:write   Order
// POST /v1/orders/{id}/refunds    { amount, reason, restock, payment_id? }   orders:refund  Order  (staff need a fresh sign-in)
//      `restock` only with everything that is left. The worker sends the money later: until then `refunded` and `payment_state` stay
//      as they were, and the history says "Refund on its way". 409 `refund_too_large` counts refunds on their way too
//      Also for a cancelled order whose refund was refused. `payment_id` is needed only for a second charge; then `restock` must be false
// POST /v1/orders/{id}/payment-received   { reference } or no body   orders:write   Order  (cash on delivery, credit; staff need a fresh sign-in)
//      An organisation's order on credit needs `reference`, the bank's name for the transfer (1 to 100 characters), and others must
//      not have one (422). 409 `reference_used` if the transfer was recorded already, here or for the organisation
// POST /v1/orders/{id}/notes      { text }                           orders:write   Order  (only staff see it)
// POST /v1/orders/{id}/returns    { lines, reason }                  orders:write   Order  (for goods that came back, also after the time for returns)
// PUT  /v1/returns/{id}  { state, refund?: Money, restock?: boolean }   orders:write, to refund also orders:refund   Return
//      requested, then approved or rejected, then received, then refunded. `restock` goes only with `received`, `refund` only with
//      `refunded`. Leave `refund` out only if no money is left to return: nobody has paid, the order was free, or it was refunded already
// GET  /v1/returns?state=                                            orders:read    Page<Return & { order_id, order_number }>
// GET  /v1/orders/{id}/invoice                                       orders:read with customers:read or orders:write   Invoice
// GET  /v1/orders/{id}/credit-notes                                  the same       Invoice[]

/** Secrets are never sent back. */
export interface PaymentSettings {
  test: boolean; cod: boolean; credit: boolean; razorpay: boolean;
  razorpay_key_id: string | null;
  /** Where Razorpay must send its messages, on this server. */
  razorpay_hook_path: string;
}
export type PaymentSettingsInput = Pick<PaymentSettings, "test" | "cod" | "credit" | "razorpay"> & {
  /** Leave it out to keep the saved keys. `hook_secret` has at least 16 characters. */
  razorpay_keys?: { key_id: string; secret: string; hook_secret: string };
};
export interface Payment {
  id: Id; order_id: Id; method: PaymentMethod;
  state: "starting" | "pending" | "paid" | "failed" | "abandoned" | "stuck";
  amount: Money; refunded: Money; /** Taken back by the buyer's bank. */ charged_back: Money; gateway_payment_id: string | null; failure: string | null;
  created_at: Time; settled_at: Time | null;
}
/** Where the gateway and Lynerrum disagree. A person must look. */
export interface PaymentDifference { payment_id: Id; kind: "amount" | "currency" | "stuck" | "refunded_elsewhere" | "refund"; seen: number | null; times: number; last_at: Time }
// GET /v1/settings/payments     settings:read   PaymentSettings
// PUT /v1/settings/payments     settings:write  PaymentSettingsInput -> PaymentSettings  (staff need a fresh sign-in)
// GET /v1/payments?order_id=&state=             orders:read     Page<Payment>, newest first
// GET /v1/payments/differences                  orders:read     PaymentDifference[]
// GET /v1/ledger/balances                       reports:read    { account: string, balance: Money }[]   debits are positive

// ---------------------------------------------------------------- customers

export interface Customer { id: Id; email: string; name: string; phone: string | null; created_at: Time; orders: number; spent: Money; organisation_id: Id | null; marketing_consent: boolean }
// POST /shop/session/code    { email }          204 always (no Idempotency-Key)
// POST /shop/session         { email, code }    Me, sets the cookie; 401 `wrong_code` (no Idempotency-Key)
// DELETE /shop/session                          204
// POST /shop/session/google/start { return_to }  -> { url } at Google, and an HttpOnly cookie for 10 minutes. 404 when the shop did not switch it on
// POST /shop/session/google       { code, state, email_code? } -> { customer: Me, return_to }, and the cookie of the customer. Google comes back to /sign-in/google.
//                                 409 `code_required`: a code was mailed to the address, send the same again with `email_code`; without it another code is mailed.
//                                 401 `wrong_code`; 401 `google_sign_in`: begin again; 503 `google_unavailable`
// GET  /shop/me   Me;  PUT /shop/me  { name, phone, marketing_consent } -> Me
// GET  /shop/me/orders  Page<Order>;  GET /shop/me/addresses Address & {id}[];  PUT/DELETE /shop/me/addresses/{id}
// GET  /shop/me/export  everything held about this person;  DELETE /shop/me  erases them
export interface Me { id: Id; email: string; name: string; phone: string | null; marketing_consent: boolean; organisation: { id: Id; name: string; role: "buyer" | "approver" | "admin" } | null }
// `q` is a whole email address or telephone number: both are encrypted, so a part of one cannot be searched.
// GET  /v1/customers?q=   customers:read  Page<Customer>;  GET /v1/customers/{id};  DELETE /v1/customers/{id} customers:write, fresh sign-in: erases

// ---------------------------------------------------------------- staff

export interface Staff { id: Id; email: string; name: string; permissions: string[]; two_factor: boolean; active: boolean; last_seen_at: Time | null }
/** The two addresses go into the shop's own client at Google. The secret goes in and never comes back. */
export interface GoogleSignIn { enabled: boolean; client_id: string | null; secret_set: boolean; shop_redirect_uri: string; shop_redirect_uri_set: boolean; desk_redirect_uri: string }
/** `client_secret` is left out to keep the saved one. `shop_redirect_uri` is only for a shop that another website stands in front of. */
export interface GoogleSignInInput { enabled: boolean; client_id: string; client_secret?: string; shop_redirect_uri?: string | null }
export interface StaffSession { staff: Staff; shop: { name: string }; fresh_until: Time | null }
// Nothing under /v1/session or /v1/invites takes an Idempotency-Key: the answers set a cookie or hold a secret.
// POST /v1/session          { email, password, code? }   StaffSession; 401 `wrong_credentials`, `code_required` when a code is needed, `wrong_code`
// GET  /v1/session/options          { google }    for anyone, before the sign-in
// POST /v1/session/google/start     { return_to } -> { url };  Google comes back to /desk/sign-in/google
// POST /v1/session/google           { code, state, two_factor_code? } -> { session: StaffSession, return_to }; 401 `code_required` and `wrong_code` as above.
//                           Only for staff who exist already, are active, and whose address Google has verified
// GET, PUT /v1/settings/google-sign-in  settings:read, settings:write with a fresh sign-in   GoogleSignIn
// POST /v1/session/fresh    { password, code? }          StaffSession: allows refunds, exports and changes to staff and keys for 10 minutes.
//       Also asked for, with 403 `fresh_sign_in_required`: the shop's settings, uploading or switching an extension, the websites that
//       may embed the shop, erasing a customer, changing a credit limit, and recording money that a business or a courier paid.
//                           Without it they answer 403 `fresh_sign_in_required`. Signing in counts as fresh
// POST /v1/session/password { password, code?, new_password }  StaffSession; signs out everywhere else
// GET  /v1/session          StaffSession;  DELETE /v1/session 204
// POST /v1/session/two-factor        { password, code? } -> { secret, uri } (code: when an authenticator is on already);  POST /v1/session/two-factor/confirm { code } -> { recovery_codes }
// GET  /v1/staff            staff:manage  Staff[];  POST /v1/staff { email, name, permissions } -> { staff, invite_url }  (fresh sign-in)
//                           The invitation is also mailed. You can give only permissions you have, else 403 `forbidden`
// PUT  /v1/staff/{id}       staff:manage  { name, permissions, active } -> Staff  (fresh sign-in); 409 `last_manager`
// POST /v1/staff/{id}/invite  staff:manage  -> { staff, invite_url }  (fresh sign-in): a new link, also to reset a password
// POST /v1/invites/{token}  { password } -> StaffSession; 422 `weak_password`; 404 once used or older than 3 days;
//                           401 `code_required` when the password is set but an authenticator is on: sign in
// GET  /v1/api-keys  settings:read  { id, label, permissions, created_at, last_four }[];  POST { label, permissions } -> { id, key }  settings:write, fresh sign-in;  DELETE /v1/api-keys/{id}  settings:write

// ---------------------------------------------------------------- desk

export interface Today {
  to_dispatch: number; returns_waiting: number; low_stock: number; reviews_waiting: number; approvals_waiting: number;
  sales_today: Money; orders_today: number; sales_7_days: { date: string; total: Money; orders: number }[];
}
// Sales are tax invoices less credit notes, tax included, on the days of the shop (Asia/Kolkata). `approvals_waiting` counts businesses
// that asked for a trade account; `low_stock` stops at 1000. Every range has at most 366 days, both ends included, and begins on the
// first of the month without `from`; else 422 `invalid_query`.
// GET /v1/reports/today                      reports:read    Today
// GET /v1/reports/sales?from=&to=&by=day|product|category  reports:read  { rows: { key, label, orders, units, total: Money }[], total: Money }
//      `key` is a day, an id, or `delivery`, `none` (no category) or `other` (all after the first 500 rows)
// GET /v1/reports/gst?month=YYYY-MM          reports:read    { month, rows: { rate_bp, taxable, cgst, sgst, igst }[], taxable, tax }, all Money but rate_bp;
//      less credit notes, so an amount can be below zero
// GET /v1/exports/{orders|customers|products|gst}.csv?from=&to=   reports:export, fresh sign-in; customers also needs customers:read
//      A list that ends without closing the connection properly is not complete. products ignores from and to
// GET /v1/reports/compliance                 reports:read    ComplianceCheck[]
export interface ComplianceCheck { code: string; title: string; state: "ok" | "attention" | "missing"; detail: string; link: string | null }
// POST /v1/imports/products  CSV body, ?dry_run=true   catalog:write, and prices:write when it has prices  { created, updated, errors: { line, detail }[] }
//      Answers 200. With an error on any line nothing is written. A dry run needs no Idempotency-Key.

// ---------------------------------------------------------------- wholesale

export interface Organisation {
  id: Id; name: string; gstin: string | null; state: "pending" | "active" | "suspended";
  kind: "buyer" | "supplier" | "both";
  /** Null once the business is erased. Left out of a PUT, it stays as it is. */
  phone: string | null;
  price_list_id: Id | null; credit_limit: Money; credit_used: Money; terms_days: number; minimum_order: Money | null;
}
/** `order_limit` is always null for an admin, who could lift it (422 otherwise). */
export interface Member { id: Id; customer_id: Id; email: string; name: string; role: "buyer" | "approver" | "admin"; order_limit: Money | null }
// Staff: GET/POST /v1/organisations, GET/PUT /v1/organisations/{id}, GET/POST /v1/organisations/{id}/members, DELETE .../members/{id}   trade:read / trade:write
//        POST and PUT of an organisation need a fresh sign-in from staff, because they set its credit
//        GET /v1/organisations?state=&limit=&after=  Page<Organisation>;  the members are a plain array, there and at /trade/members
//        POST /v1/organisations/{id}/payments { amount, reference }  trade:write, fresh sign-in  records money received against credit -> Organisation; 409 `reference_used`
//        A transfer for one order is recorded with POST /v1/orders/{id}/payment-received instead. Both share one list of references, in
//        which spaces and small letters make no difference, so the second is refused
//        GET  /v1/organisations/{id}/payments?limit=&after=  trade:read  Page<OrganisationPayment>, newest first
//        POST /v1/organisations/{id}/payments/{payment_id}/reverse { reason }  trade:write, fresh sign-in -> Organisation
//        Undoes a mistyped payment with a second entry in the ledger; then the same reference can be recorded again.
//        409 `already_reversed`; 409 `order_payment` for money that paid one order: refund the order instead
export interface OrganisationPayment {
  id: Id; amount: Money; reference: string;
  /** The one order that it paid. Null: it counts towards everything. */
  order_id: Id | null;
  recorded_by: string; created_at: Time;
  reversed: { at: Time; by: string; reason: string } | null;
}
// Buyers. 403 `no_organisation` without one, `organisation_not_active` while it is pending or suspended (reading /trade/me, orders,
// approvals and the statement still works), `not_a_buyer`, `role`:
// POST /trade/apply        { name, gstin, kind, phone }  (customer session, no organisation yet) -> Organisation in state pending; 403 `address_not_proven` for a host's user who has not confirmed the address
// GET  /trade/me           { organisation: Organisation, member: Member }
// GET  /trade/catalog?q=   Page<TradeRow>
export interface TradeRow { variant_id: Id; sku: string; title: string; variant_title: string; image: Media | null; pack_size: number; tiers: PriceTier[]; tax_inclusive: boolean; available: number; last_ordered: number | null }
// POST /trade/lines        { text }  pasted "SKU quantity" lines -> { lines: { sku, quantity, variant_id }[], unknown: string[] }  (no Idempotency-Key)
// POST /trade/quote        QuoteRequest -> Quote   (no Idempotency-Key); `coupon` must be null. With a pincode the total has delivery in it
// POST /trade/orders       { lines, shipping: Address, po_number, payment_method: "credit" | "test" | "razorpay", expected_total } -> CheckoutResult
//      409 `price_changed` with `quote`, `out_of_stock`, `credit_exceeded`; 422 `below_minimum`
// POST /trade/orders/{id}/pay  -> { next: NextStep }  how to pay an order after its approval (no Idempotency-Key)
// GET  /trade/orders       Page<Order>;  GET /trade/orders/{id};  POST /trade/orders/{id}/repeat -> { lines: { variant_id, quantity }[], changes: string[] }
// GET  /trade/approvals    Page<Order>;  POST /trade/approvals/{order_id} { decision: "approve" | "reject", note } -> Order
//      For approvers and admins; 403 `own_order`, `over_limit`. A rejection needs a note, which the buyer gets
// GET  /trade/statement?from=&to=  { opening: Money, entries: { at, text, debit: Money | null, credit: Money | null, balance: Money }[], closing: Money, due: { date, amount }[] }
// GET  /trade/members, POST /trade/members { email, name, role, order_limit }, PUT/DELETE /trade/members/{id}   admin only
//      The email of a member cannot be changed. 409 `last_admin`, `already_member`, `cannot_add` (belongs to another organisation)
// Suppliers:
// Staff first say which products a supplier sends: GET/PUT /v1/organisations/{id}/supplies { product_ids: Id[] }  trade:read / trade:write
//      PUT replaces the whole list. 409 `supplied_by_another`; 422 for an unknown product or an organisation of kind "buyer"
// GET  /trade/supply/orders?limit=&after=  Page<SupplyOrder>, newest first: accepted orders with those products, only the supplier's own
//      lines, no prices. Gone 30 days after they were sent. 403 `not_a_supplier`, `organisation_not_active`, `no_organisation`
// POST /trade/supply/orders/{id}/dispatch { carrier, tracking } -> SupplyOrder   sends all of the supplier's lines; 409 if they were sent
export interface SupplyOrder { id: Id; order_number: string; state: "new" | "dispatched"; lines: { sku: string; title: string; quantity: number }[]; ship_to: Address; placed_at: Time }

// ---------------------------------------------------------------- webhooks and journal

export interface Webhook { id: Id; url: string; events: string[]; active: boolean; last_status: number | null; failures: number }
export interface WebhookDelivery { id: Id; kind: string; state: "queued" | "done" | "dead"; tries: number; last_status: number | null; last_error: string | null; created_at: Time; next_try_at: Time | null }
export interface JournalEntry {
  /** Null for a few seconds, until the entry is sealed. */
  seq: number | null;
  at: Time; kind: string; entity_id: Id; data: Record<string, unknown>; sealed: boolean;
}
export interface JournalSeal { seal_no: number; first_seq: number; last_seq: number; hash: string; previous_hash: string; sealed_at: Time; signature: string }
// GET    /v1/webhooks                   Webhook[]                                            webhooks:manage, as all of these
// POST   /v1/webhooks                   { url, events } -> { webhook: Webhook, secret: string }   the only time the secret is shown; fresh sign-in
// PUT    /v1/webhooks/{id}              { url, events, active } -> Webhook   (fresh sign-in)
// DELETE /v1/webhooks/{id}              204
// POST   /v1/webhooks/{id}/test         -> { delivery_id }   no body; sent within seconds, see the deliveries (no Idempotency-Key)
// GET    /v1/webhooks/{id}/deliveries   Page<WebhookDelivery>, newest first
// GET /v1/journal?entity_id=   reports:read  Page<JournalEntry>, newest first
// GET /v1/journal/seals        reports:read  Page<JournalSeal>, newest first
// GET /v1/journal/key          reports:read  { algorithm: "Ed25519", public_key: string }   checks the seals
// A webhook is a POST with `lynerrum-event-id` and `lynerrum-signature: t=<unix seconds>,v1=<hex HMAC-SHA256(secret, "<t>.<body>")>`.
// Events: order.placed order.paid order.dispatched order.completed order.cancelled order.refunded return.requested stock.low product.updated

// ---------------------------------------------------------------- extensions

export interface Extension { id: Id; name: string; hook: "discount" | "shipping" | "validate"; active: boolean;
  /** What a failing `validate` means for the order. "refuse" unless chosen otherwise; the other hooks are always "allow". */
  on_error: "allow" | "refuse";
  size_bytes: number; updated_at: Time; last_error: string | null }
// GET /v1/extensions, POST /v1/extensions?name=&hook=&on_error=  raw .wasm body (starts switched off), PUT /v1/extensions/{id} { active, on_error? }, DELETE   extensions:manage; all but GET need a fresh sign-in
// POST /v1/extensions/{id}/try  { lines: { variant_id, sku?, quantity, unit: Money }[], coupon?, pincode?, shipping?: Money } -> { output, fuel_used, error }   (no Idempotency-Key)
// docs/extensions.md describes what a module gets and answers.

// ---------------------------------------------------------------- embedding

// GET/PUT /v1/settings/embedding  { origins: string[] }   settings:read / settings:write and a fresh sign-in
// POST /v1/embed-tokens  { origin, scopes: ("catalog" | "cart")[] } -> { token, expires_at }   settings:write (no Idempotency-Key)
// A token goes in the header `X-Lynerrum-Embed`; /shop/info, /shop/products*, /shop/cart* and /shop/delivery accept it with CORS for its origin.
//   It lasts 15 minutes; 401 `embed_token` means: ask the host's server for a new one. Reviews and everything
//   about a person stay closed. Of all cookies only the cart's passes.
// POST /v1/host-sessions { subject, email, name } -> { token, expires_at }   customers:write, API keys only: staff get 403 `key_required` (no Idempotency-Key): for a host application's user, 10 minutes, works once
// POST /shop/session/host { token, code? } -> Me   (no Idempotency-Key): the panel exchanges the token for a session of 12 hours, in a cookie that works in a frame.
//   401 `host_token`: ask the host for a new one. 409 `code_required`: the address has an account that this user never opened.
//   Then POST /shop/session/code { email }, and send the same token again with the code; 401 `wrong_code`. Needed once for each user.
// GET/PUT /v1/settings/host-sign-in { trust_email: boolean }   settings:read / settings:write and a fresh sign-in (no Idempotency-Key): true skips the code. Off by default

/** Messages between a panel at /panel/desk or /panel/trade and the page around it. docs/embedding.md has the rules. */
export type PanelToHost =
  | { lynerrum: 1; type: "ready" }
  | { lynerrum: 1; type: "resize"; height: number }
  | { lynerrum: 1; type: "navigate"; path: string }
  | { lynerrum: 1; type: "signed_out" };
export type HostToPanel =
  | { lynerrum: 1; type: "session"; token: string }
  | { lynerrum: 1; type: "mode"; mode: "light" | "dark" }
  | { lynerrum: 1; type: "open"; path: string };

// ---------------------------------------------------------------- pages
// `lynerrum serve --web <dir>` serves a build with index.html (Store), desk.html, trade-desk.html and operator.html
// (or desk/index.html and so on), and hashed files in /assets.
// Store pages: /p/{product slug} and /c/{category slug} answer 404 when there is none. Every other path that is
// not of the API gives the Store page. /checkout and /trade-desk have their own content policy, the only one that lets the payment
// provider in, so open it with a full page load, not by client routing.
// The server writes into <script type="application/json" id="lynerrum-data"> what these addresses would answer:
export type FirstData = { "/shop/info"?: ShopInfo; panel?: { origins: string[] } } & Record<`/shop/products/${string}`, ShopProduct>;

// ---------------------------------------------------------------- console

export interface Tenant {
  id: Id; slug: string; name: string; plan: string; cell: string;
  state: "active" | "suspended" | "closing"; domains: string[]; created_at: Time;
  usage: { orders_30_days: number; products: number; staff: number; storage_bytes: number };
}
export interface Plan { code: string; name: string; monthly: Money; limits: { products: number; staff: number; orders_per_month: number }; modules: string[] }
// POST /console/session { email, password, code } ; GET, DELETE /console/session
// GET /console/tenants?q=  Page<Tenant>;  POST /console/tenants { slug, name, plan, owner_email, host } -> { tenant, invite_url }
// GET/PUT /console/tenants/{id} { name, plan, state };  POST /console/tenants/{id}/domains { host };  DELETE .../domains/{host}
// GET /console/plans;  PUT /console/plans/{code}
// GET /console/health  { database_ms, worker_seen_at, queue_depth, failed_jobs, version }
// POST /console/signup { shop_name, slug, email }  public, rate limited: creates a trial shop and mails an invite
// GET /console/trail?tenant_id=  Page<{ id, at, operator_id, action, tenant_id, detail }>  what operators did
// POST /console/invites/{token} { password } -> { secret, uri };  POST /console/invites/{token}/confirm { code } -> 204, signed in.
//   The page is /operator/invite/{token}. Every /console path is 404 at a shop's host.
// PUT below /console, and taking a host away, need a sign-in of the last ten minutes: 403 `fresh_sign_in_required` means sign in again.
// POST .../domains -> { host, verified, txt_name, txt_value }; repeat it when the TXT record is there.
// Plan.limits also takes storage_bytes and api_requests_per_day; null means no limit. Above a limit: 403 `plan_limit`. A module that is not in the plan: 403 `not_in_plan` (only `extensions` is checked).
// Tenant also has delete_after (Time | null), pending_domains (null in lists) and usage.api_requests_today.
// Health also has worker_round_ms, queues: { events, webhooks, mails } and tenants: [{ tenant_id, errors, failed_jobs }].
// POST /v1/takeouts -> { id };  GET /v1/takeouts  [{ id, state, bytes, asked_at, changed_at }];
//   POST /v1/takeouts/{id}/download  the shop's whole data as NDJSON, once. Staff only, with reports:export, staff:manage
//   and a fresh sign-in.
// The console never shows orders, customers or products of a tenant.
