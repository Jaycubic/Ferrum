# SPDX-License-Identifier: AGPL-3.0-only
"""A pretend Lynerrum, only to test the attack suite and the load tests themselves.

It keeps everything in memory and follows contract.ts just far enough. `weak` names
the defences to switch off: then the matching attack must report FAILED. An attack
that passes against a server without the defence would be worthless.
"""

import csv
import hashlib
import hmac
import io
import json
import re
import secrets
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

ROUTES = """
GET /health/live; GET /health/ready; GET /openapi.json; POST /v1/stock/receipts stock:write; POST /v1/stock/holds stock:write
DELETE /v1/stock/holds/{hold_id} stock:write; GET /v1/stock/levels/{variant_id}/{location_id} stock:read
GET /v1/products catalog:read; POST /v1/products catalog:write; GET /v1/products/{id} catalog:read
DELETE /v1/products/{id} catalog:write; PUT /v1/products/{id} catalog:write
GET /v1/categories catalog:read; POST /v1/categories catalog:write; DELETE /v1/categories/{id} catalog:write; POST /v1/media catalog:write
GET /v1/settings/shop settings:read; PUT /v1/settings/shop settings:write; PUT /v1/settings/embedding settings:write
POST /v1/embed-tokens settings:write; GET /v1/webhooks webhooks:manage; POST /v1/webhooks webhooks:manage
DELETE /v1/webhooks/{id} webhooks:manage; POST /v1/webhooks/{id}/test webhooks:manage
GET /v1/exports/products.csv reports:export; POST /v1/staff staff:manage; POST /v1/session; GET /v1/session -; DELETE /v1/session
POST /v1/session/fresh -; GET /v1/orders orders:read; GET /v1/orders/counts orders:read; GET /v1/orders/{id} orders:read
POST /v1/orders/{id}/payment-received orders:write; POST /v1/orders/{id}/refunds orders:refund
GET /shop/info; GET /shop/products; GET /shop/products/{slug}; GET /shop/cart; PUT /shop/cart/lines/{variant_id}; PUT /shop/cart/coupon
POST /shop/checkout; GET /shop/orders/{number}; GET /shop/orders/{number}/invoice; GET /shop/orders/{number}/credit-notes; POST /shop/orders/{number}/cancel
POST /shop/session; POST /shop/session/code; GET /shop/me customer; POST /shop/test-payments/{id}; POST /shop/payments/{id}/razorpay; POST /shop/session/host; POST /hooks/razorpay/{tenant_id}
GET /trade/catalog member; POST /trade/quote member; POST /trade/orders member; GET /console/tenants operator; POST /console/session
POST /v1/invites/{token}; POST /console/invites/{token}; POST /console/invites/{token}/confirm
"""
PERMISSIONS = sorted({w for w in ROUTES.replace(";", " ").split() if re.fullmatch(r"\w+:\w+", w)})
JSON, CORS = "application/json", "Access-Control-Allow-Origin"


class Problem(Exception):
    def __init__(self, status, code, detail="Refused.", headers=None):
        super().__init__(code)
        self.status, self.code, self.detail, self.headers = status, code, detail, headers or {}


def need(condition, status=422, code="invalid_body"):
    if not condition:
        raise Problem(status, code)


def fields(body, *names):
    need(isinstance(body, dict) and set(body) <= set(names))
    return [body.get(name) for name in names]


def is_id(value):
    try:
        return isinstance(value, str) and bool(uuid.UUID(value))
    except ValueError:
        return False


def money(amount):
    return {"amount": amount, "currency": "INR"}


class Tenant:
    def __init__(self, slug, variants):
        self.id, self.slug, self.host = str(uuid.uuid4()), slug, f"{slug}.localhost"
        self.key, self.weak_key = f"ly_{secrets.token_hex(20)}", f"ly_{secrets.token_hex(20)}"
        self.staff = {"email": f"owner@{slug}.example.test", "password": secrets.token_urlsafe(16)}
        self.customers = {secrets.token_urlsafe(24): f"c{n}@{slug}.example.test" for n in range(4)}
        self.stock, self.holds, self.answers, self.products, self.categories = {}, {}, {}, {}, {}
        self.webhooks, self.sessions, self.carts, self.orders, self.embeds = {}, set(), {}, {}, {}
        self.variants, self.coupon_uses, self.events, self.origins = {}, 0, set(), []
        self.settings = {"name": slug, "theme": {"accent": "#0b6e4f", "font": "anek", "radius": 8}, "home": []}
        for n in range(variants):
            self.product(f"p{n}", f"Thing {n}", 1000 + n, 100_000)
        self.scarce = self.product("scarce", "Last ones", 5000, 20)
        self.hook_secret = secrets.token_hex(16)
        self.pending = self.order([(self.first(), 1)], "razorpay", 0)

    def product(self, slug, title, price, available):
        variant = {"id": str(uuid.uuid4()), "sku": slug.upper(), "pack_size": 1, "available": available, "unit": money(price)}
        made = {"id": str(uuid.uuid4()), "slug": slug, "title": title, "variants": [variant]}
        self.products[made["id"]] = made
        self.variants[variant["id"]] = variant
        return made

    def first(self):
        return next(iter(self.variants.values()))

    def order(self, lines, method, discount):
        total = sum(v["unit"]["amount"] * q for v, q in lines) - discount
        order = {
            "id": str(uuid.uuid4()), "number": f"{self.slug[0].upper()}-{len(self.orders) + 1}", "token": secrets.token_urlsafe(24),
            "total": money(total), "discount": money(discount), "refunded": money(0), "payment_method": method,
            "payment_state": "pending", "steps": [{"amount": money(total + discount)}, {"amount": money(-discount)}],
            "gateway_order_id": "order_" + secrets.token_hex(6)}
        self.orders[order["number"]] = order
        return order

    def demo(self):
        who = [{"email": e, "cookie": f"customer={c}"} for c, e in self.customers.items()]
        return {
            "id": self.id, "slug": self.slug, "host": self.host, "api_key": self.key, "limited_api_key": self.weak_key,
            "staff": [{**self.staff, "totp_secret": None}], "customers": who[:2], "pincode": "560001", "state_code": "29",
            "location_id": str(uuid.uuid4()), "products": [p for p in self.products.values() if p is not self.scarce],
            "scarce_variant": {**self.scarce["variants"][0]}, "coupon": {"code": "ONCE", "max_uses": 1},
            "organisation": {"id": str(uuid.uuid4()), "buyer": who[2], "approver": who[3]},
            "razorpay": {"webhook_secret": self.hook_secret, "pending_order": {
                **{k: self.pending[k] for k in ("number", "token", "gateway_order_id")}, "payment_id": self.pending["id"], "amount": self.pending["total"]}}}


class Shops:
    def __init__(self, weak=(), variants=5):
        self.weak, self.lock = set(weak), threading.RLock()
        self.tenants = [Tenant("north", variants), Tenant("south", variants)]
        self.tries, self.codes = {}, {}
        with tempfile.NamedTemporaryFile(prefix="mock-mail-", delete=False) as file:
            self.mail = file.name
        self.demo = {"version": 1, "tenants": [t.demo() for t in self.tenants]}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    shops = None

    def log_message(self, *_):
        pass

    def handle_any(self):
        self.extra, self.was_read, self.close_connection = {}, False, True
        try:
            status, body = self.route()
        except Problem as p:
            status, body = p.status, {"code": p.code, "detail": p.detail}
            self.extra.update(p.headers)
        except Exception as error:
            print(f"mock: {self.command} {self.path[:80]}: {type(error).__name__}: {error}", file=sys.stderr)
            status, body = 500, {"code": "internal", "detail": "sqlx: error" if "errors" in self.weak else "Failed."}
        self.drain()
        kind = self.extra.pop("Content-Type", JSON if status < 400 else "application/problem+json")
        data = body if isinstance(body, bytes) else b"" if body is None else json.dumps(body).encode()
        self.send_response_only(status)
        for name, value in {"Content-Type": kind, "Content-Length": len(data), "X-Content-Type-Options": "nosniff",
                            "Cache-Control": "no-store", "Connection": "close", **self.extra}.items():
            self.send_header(name, str(value))
        self.end_headers()
        self.wfile.write(data)

    def drain(self):
        """Closing with something unread would reset the connection and lose the answer."""
        size = int(self.headers.get("Content-Length") or 0)
        if not self.was_read and size <= 65_536 and not self.headers.get("Transfer-Encoding"):
            self.rfile.read(size)

    do_GET = do_POST = do_PUT = do_DELETE = do_OPTIONS = handle_any

    @property
    def weak(self):
        return self.shops.weak

    def read(self, limit=65_536):
        self.was_read = True
        lengths = self.headers.get_all("Content-Length") or []
        if self.headers.get("Transfer-Encoding"):
            need(not lengths, 400, "bad_request")
            data = b""
            while size := int(self.rfile.readline().strip() or b"0", 16):
                data += self.rfile.read(size)
                self.rfile.readline()
                need(len(data) <= limit, 413, "body_too_large")
            return data
        need(len(lengths) < 2, 400, "bad_request")
        size = int(lengths[0]) if lengths else 0
        need(size <= limit or "big" in self.weak, 413, "body_too_large")
        return self.rfile.read(size)

    def json(self):
        self.raw = self.read()

        def once(pairs):
            need(len(dict(pairs)) == len(pairs))
            return dict(pairs)

        try:
            return json.loads(self.raw, object_pairs_hook=once)
        except (ValueError, RecursionError):
            raise Problem(400, "invalid_json") from None

    def tenant(self):
        hosts = self.headers.get_all("Host") or [""]
        host = hosts[0].rsplit(":", 1)[0]
        if "forwarded" in self.weak:
            host = self.headers.get("X-Forwarded-Host", host)
        found = next((t for t in self.shops.tenants if t.host == host), None)
        if not found and host in ("127.0.0.1", "console.localhost"):
            found = self.shops.tenants[0]
        need(found and len(hosts) == 1, 404, "not_found")
        return found

    def cookies(self):
        return dict(c.strip().split("=", 1) for c in (self.headers.get("Cookie") or "").split(";") if "=" in c)

    def staff(self, permission):
        """The tenant of a key, or of a session of staff at this host."""
        scheme, _, key = (self.headers.get("Authorization") or "").partition(" ")
        for t in self.shops.tenants:
            if scheme.lower() == "bearer" and secrets.compare_digest(key.encode(), t.key.encode()):
                return t
            if scheme.lower() == "bearer" and key == t.weak_key:
                need(permission == "catalog:read" or "permission" in self.weak, 403, "forbidden")
                return t
        if self.cookies().get("staff"):
            t = self.tenant()
            need(self.cookies()["staff"] in t.sessions, 401, "unauthorized")
            if self.command != "GET" and "csrf" not in self.weak:
                need(self.headers.get("Origin") in (None, f"https://{t.host}"), 403, "cross_site")
                need(self.headers.get("Origin") or self.headers.get("Sec-Fetch-Site") == "same-origin", 403, "cross_site")
                need(self.headers.get("Sec-Fetch-Site") in (None, "same-origin"), 403, "cross_site")
            return t
        raise Problem(401, "unauthorized")

    def once(self, t, op, work):
        key = self.headers.get("Idempotency-Key") or ""
        need(re.fullmatch(r"[!-~]{8,128}", key), 400, "idempotency_key_required")
        with self.shops.lock:
            place, digest = (op, key), hashlib.sha256(self.raw).digest()
            if place in t.answers and "replay" not in self.weak:
                old, answer = t.answers[place]
                need(old == digest, 409, "idempotency_mismatch")
                return 201, answer
            answer = work()
            t.answers[place] = digest, answer
            return 201, answer

    def limited(self, *names):
        """Counts a try for each name."""
        if "guessing" in self.weak:
            return
        with self.shops.lock:
            for name in names:
                self.shops.tries[name] = self.shops.tries.get(name, 0) + 1
                need_wait = self.shops.tries[name] > 20
                if need_wait:
                    raise Problem(429, "too_many", headers={"Retry-After": "60"})

    def route(self):
        path = urlsplit(self.path).path
        if self.headers.get("Origin") and "cors" in self.weak:
            self.extra[CORS] = self.headers["Origin"]
        for method, template, name, permission in TABLE:
            match = re.fullmatch(re.sub(r"\{\w+\}", "([^/]+)", template).replace(".csv", r"\.csv"), path)
            if match and method == self.command:
                if template.startswith("/console/") and "console" not in self.weak:
                    need((self.headers.get("Host") or "").rsplit(":", 1)[0] == "console.localhost", 404, "not_found")
                if permission and permission not in ("customer", "member", "operator"):
                    self.t = self.staff(permission)
                elif permission == "operator":
                    raise Problem(401, "unauthorized")
                elif template.startswith(("/shop", "/trade")):
                    self.t = self.tenant()
                    if permission in ("customer", "member"):
                        who = list(self.t.customers)
                        need(self.cookies().get("customer") in who, 401, "unauthorized")
                        # The last two belong to the organisation.
                        need(permission == "customer" or self.cookies()["customer"] in who[2:], 403, "forbidden")
                return getattr(self, name)(*match.groups())
        page = {"/": "Shop", "/checkout": "Checkout", "/cart": "Cart", "/desk": "Desk", "/trade-desk": "Trade", "/operator": "Console"}
        if path == "/operator" and "console" not in self.weak:
            need(self.headers.get("Host") == "console.localhost", 404, "not_found")
        slug = path.removeprefix("/p/")
        if self.command == "GET" and (path in page or path.startswith("/p/")):
            title = next((p["title"] for p in self.tenant().products.values() if p["slug"] == slug), page.get(path, "?"))
            if "script" not in self.weak:
                title = title.replace("&", "&amp;").replace("<", "&lt;")
            inline = " 'unsafe-inline'" if "csp" in self.weak else ""
            self.extra.update({"Content-Type": "text/html", "Referrer-Policy": "same-origin", "Content-Security-Policy":
                f"default-src 'none'; script-src 'self'{inline}; base-uri 'none'; frame-ancestors 'self'; form-action 'self'"})
            return 200, f"<!doctype html><title>{title}</title>".encode()
        raise Problem(404, "not_found")

    # ---- the routes, named after their method and path

    def get_health_live(self):
        return 200, None

    get_health_ready = get_health_live

    def get_openapi_json(self):
        paths = {}
        for method, path, _, permission in TABLE:
            route = paths.setdefault(path, {})[method.lower()] = {"responses": {"200": {"description": "Done"}}}
            if permission:
                route["security"] = [{"key": [permission] if ":" in permission else []}]
        return 200, {"openapi": "3.1.0", "info": {"title": "Mock", "version": "0"}, "paths": paths}

    def line(self, body):
        variant, place, quantity = fields(body, "variant_id", "location_id", "quantity")
        need(is_id(variant) and is_id(place))
        need(type(quantity) is int and (0 < quantity <= 1_000_000 or "quantity" in self.weak))
        return (variant, place), quantity

    def post_v1_stock_receipts(self):
        place, quantity = self.line(self.json())

        def work():
            level = self.t.stock.setdefault(place, [0, 0])
            level[0] += quantity
            return self.get_v1_stock_levels_id_id(*place)[1]

        return self.once(self.t, "receive", work)

    def post_v1_stock_holds(self):
        (lines,) = fields(self.json(), "lines")
        need(isinstance(lines, list) and 0 < len(lines) <= 200)
        lines = [self.line(line) for line in lines]
        if "oversell" in self.weak:
            for place, quantity in lines:
                level = self.t.stock.get(place, [0, 0])
                need(level[0] - level[1] >= quantity, 409, "out_of_stock")
            time.sleep(0.05)

        def work():
            for place, quantity in lines:
                level = self.t.stock.get(place, [0, 0])
                need(level[0] - level[1] >= quantity or "oversell" in self.weak, 409, "out_of_stock")
                level[1] += quantity
            hold_id = str(uuid.uuid4())
            self.t.holds[hold_id] = lines
            return {"hold_id": hold_id, "expires_at": "2030-01-01T00:00:00Z"}

        return self.once(self.t, "hold", work)

    def delete_v1_stock_holds_id(self, hold_id):
        need(hold_id in self.t.holds, 404, "not_found")
        for place, quantity in self.t.holds.pop(hold_id):
            self.t.stock[place][1] -= quantity
        return 204, None

    def get_v1_stock_levels_id_id(self, variant, place):
        t = self.t
        if "tenant" in self.weak:
            t = self.shops.tenants[0]
        received, held = t.stock.get((variant, place), [0, 0])
        return 200, {"variant_id": variant, "location_id": place, "received": received, "available": received - held, "held": held, "sold": 0}

    def page(self, items):
        limit = parse_qs(urlsplit(self.path).query).get("limit", ["50"])[0]
        need(re.fullmatch(r"[1-9]\d?|100", limit), 400, "invalid_query")
        return 200, {"items": list(items)[: int(limit)], "next": None}

    def get_v1_products(self):
        return self.page(self.t.products.values())

    def get_v1_products_id(self, one):
        where = self.shops.tenants if "ids" in self.weak else [self.t]
        found = next((t.products[one] for t in where if one in t.products), None)
        need(found, 404, "not_found")
        return 200, found

    def put_v1_products_id(self, one):
        self.json()
        return self.get_v1_products_id(one)

    def delete_v1_products_id(self, one):
        self.get_v1_products_id(one)
        self.t.products.pop(one, None)
        return 204, None

    def post_v1_products(self):
        body = self.json()
        need(isinstance(body, dict) and body.get("title") and body.get("slug"))
        for block in body.get("description", []):
            need(set(block) == {"type", "text"} and block["type"] == "paragraph")
        return self.once(self.t, "product", lambda: self.t.product(body["slug"], body["title"], 100, 0))

    def get_v1_categories(self):
        return 200, list(self.t.categories.values())

    def post_v1_categories(self):
        if self.headers.get("Content-Type") != JSON:
            raise Problem(415, "not_json")
        _, slug, name, _ = fields(self.json(), "parent_id", "slug", "name", "position")
        need(slug and name)
        one = str(uuid.uuid4())
        return self.once(self.t, "category", lambda: self.t.categories.setdefault(one, {"id": one, "slug": slug, "name": name}))

    def delete_v1_categories_id(self, one):
        need(self.t.categories.pop(one, None), 404, "not_found")
        return 204, None

    def post_v1_media(self):
        self.read(2_000_000)
        raise Problem(422, "not_a_picture")

    def get_v1_settings_shop(self):
        return 200, self.t.settings

    def put_v1_settings_shop(self):
        body = self.json()
        need(isinstance(body, dict) and set(body) == set(self.t.settings))
        need(re.fullmatch("#[0-9a-f]{6}", body["theme"]["accent"]) and body["theme"]["font"] in ("anek", "serif"))
        need(type(body["theme"]["radius"]) is int and all(s.get("link", "/").startswith("/") for s in body["home"]))
        self.t.settings = body
        return 200, body

    def put_v1_settings_embedding(self):
        (self.t.origins,) = fields(self.json(), "origins")
        return 200, {"origins": self.t.origins}

    def post_v1_embed_tokens(self):
        origin, scopes = fields(self.json(), "origin", "scopes")
        need(origin in self.t.origins)
        token = secrets.token_urlsafe(24)
        self.t.embeds[token] = origin, scopes
        return 201, {"token": token, "expires_at": "2030-01-01T00:00:00Z"}

    def get_v1_webhooks(self):
        return 200, list(self.t.webhooks.values())

    def post_v1_webhooks(self):
        url, events, active = fields(self.json(), "url", "events", "active")
        safe = isinstance(url, str) and re.fullmatch(r"https://[a-z0-9-]+(\.[a-z0-9-]+)*\.[a-z]{2,}/?.*", url)
        need(safe or "ssrf" in self.weak)
        one = str(uuid.uuid4())
        self.t.webhooks[one] = {"id": one, "url": url, "events": events, "active": active}
        return 201, {"webhook": self.t.webhooks[one], "secret": "x"}

    def delete_v1_webhooks_id(self, one):
        need(self.t.webhooks.pop(one, None), 404, "not_found")
        return 204, None

    def post_v1_webhooks_id_test(self, one):
        import http.client  # Only a mock without its defence gets here.
        parts = urlsplit(self.t.webhooks[one]["url"])
        try:
            if parts.hostname in ("127.0.0.1", "localhost"):
                connection = http.client.HTTPConnection(parts.hostname, parts.port, timeout=0.5)
                connection.connect()
                connection.close()
        except (OSError, ValueError):
            pass
        return 200, {"delivered": False}

    def get_v1_exports_products_csv(self):
        out = io.StringIO()
        for p in self.t.products.values():
            title = p["title"]
            if title[:1] in "=+-@\t\r" and "csv" not in self.weak:
                title = "'" + title
            csv.writer(out).writerow([p["slug"], title])
        self.extra["Content-Type"] = "text/csv"
        return 200, out.getvalue().encode()

    def post_v1_staff(self):
        fields(self.json(), "email", "name", "permissions")
        host = self.headers["Host"] if "invite" in self.weak else self.t.host
        return 201, {"staff": {}, "invite_url": f"https://{host}/desk/invite/x"}

    def post_v1_session(self):
        t = self.tenant()
        email, password = fields(self.json(), "email", "password")
        self.limited(self.headers["X-Forwarded-For"].split(",")[-1], email)
        if "enumeration" in self.weak:
            need(email == t.staff["email"], 401, "no_such_account")
        need((email, password) == (t.staff["email"], t.staff["password"]), 401, "wrong_login")
        self.shops.tries.clear()
        session = secrets.token_urlsafe(24)
        t.sessions.add(session)
        flags = "" if "cookie" in self.weak else "; HttpOnly; Secure; SameSite=Lax"
        self.extra["Set-Cookie"] = f"staff={session}; Path=/{flags}"
        return 201, {"staff": {"email": email}}

    def get_v1_session(self):
        return 200, {"shop": {"name": self.t.slug}}

    def post_v1_session_fresh(self):
        return 200, {}

    def delete_v1_session(self):
        if "logout" not in self.weak:
            self.tenant().sessions.discard(self.cookies().get("staff"))
        return 204, None

    def get_v1_orders(self):
        return self.page(self.t.orders.values())

    def get_v1_orders_counts(self):
        return 200, {"placed": len(self.t.orders)}

    def get_v1_orders_id(self, one):
        found = next((o for o in self.t.orders.values() if o["id"] == one), None)
        need(found, 404, "not_found")
        return 200, found

    def post_v1_orders_id_payment_received(self, one):
        order = self.get_v1_orders_id(one)[1]
        order["payment_state"] = "paid"
        return 200, order

    def post_v1_orders_id_refunds(self, one):
        order = self.get_v1_orders_id(one)[1]
        amount = fields(self.json(), "amount", "reason", "restock")[0]
        with self.shops.lock:
            left = order["total"]["amount"] - order["refunded"]["amount"]
            need(amount["currency"] == "INR" and 0 < amount["amount"])
            need(amount["amount"] <= left or "refund" in self.weak)
            order["refunded"] = money(order["refunded"]["amount"] + amount["amount"])
        return 200, order

    def get_shop_info(self):
        return 200, {"name": self.t.slug}

    def get_shop_products(self):
        token = self.headers.get("X-Lynerrum-Embed")
        origin, _ = self.t.embeds.get(token, (None, None))
        if origin and origin == self.headers.get("Origin"):
            self.extra[CORS] = origin
        return self.page({**p, "from": p["variants"][0]["unit"]} for p in self.t.products.values())

    def get_shop_products_slug(self, slug):
        found = next((p for p in self.t.products.values() if p["slug"] == slug), None)
        need(found, 404, "not_found")
        return 200, found

    def cart(self):
        need(not self.headers.get("X-Lynerrum-Embed"), 403, "forbidden")
        name = self.cookies().get("cart")
        if name in self.t.carts:
            return self.t.carts[name]
        if not (name and "planted" in self.weak):
            name = secrets.token_urlsafe(24)
        flags = "" if "cookie" in self.weak else "; HttpOnly; Secure; SameSite=Lax"
        self.extra["Set-Cookie"] = f"cart={name}; Path=/{flags}"
        return {"name": name, "lines": {}, "coupon": None, "id": str(uuid.uuid4())}

    def shown(self, cart):
        lines = [(self.t.variants[v], q) for v, q in cart["lines"].items()]
        total = sum(v["unit"]["amount"] * q for v, q in lines)
        quote = {"total": money(total - (100 if cart["coupon"] else 0)), "lines": [{"unit": v["unit"], "quantity": q} for v, q in lines]}
        return 200, {"id": cart["id"], "lines": quote["lines"], "quote": quote if lines else None, "coupon": cart["coupon"], "problems": []}

    def get_shop_cart(self):
        return self.shown(self.cart())

    def put_shop_cart_lines_id(self, variant):
        body = self.json()
        if "price" in self.weak:
            body = {"quantity": body["quantity"]}
        (quantity,) = fields(body, "quantity")
        need(type(quantity) is int and 0 <= quantity <= 100_000)
        need(variant in self.t.variants, 404, "not_found")
        cart = self.cart()
        self.t.carts[cart["name"]] = cart
        cart["lines"][variant] = quantity
        return self.shown(cart)

    def put_shop_cart_coupon(self):
        (code,) = fields(self.json(), "code")
        need(code in (None, "ONCE") and self.t.coupon_uses < 1)
        cart = self.cart()
        cart["coupon"] = code
        return self.shown(cart)

    def post_shop_checkout(self):
        body = self.json()
        _, _, _, _, method, expected, _ = fields(body, "email", "shipping", "billing", "gstin", "payment_method", "expected_total", "po_number")
        need(method in ("cod", "test"))
        name = self.cookies().get("cart")

        def work():
            cart = self.t.carts.get(name)
            need(cart and cart["lines"], 409, "empty_cart")
            total = self.shown(cart)[1]["quote"]["total"]
            need(expected == total or "total" in self.weak, 409, "price_changed")
            need(not cart["coupon"] or self.t.coupon_uses < 1 or "coupon" in self.weak, 409, "coupon_not_valid")
            lines = [(self.t.variants[v], q) for v, q in cart["lines"].items()]
            need(all(v["available"] >= q for v, q in lines) or "flash" in self.weak, 409, "out_of_stock")
            for v, q in lines:
                v["available"] -= q
            self.t.coupon_uses += bool(cart["coupon"])
            if "double" not in self.weak:
                del self.t.carts[name]
            order = self.t.order(lines, method, 100 if cart["coupon"] else 0)
            after = {"type": "done"} if method == "cod" else {"type": "redirect", "url": f"/pay/{order['id']}"}
            return {"order": order, "next": after}

        return self.once(self.t, "checkout", work)

    def get_shop_orders_number(self, number):
        token = parse_qs(urlsplit(self.path).query).get("token", [""])[0]
        order = self.t.orders.get(number)
        need(order and (token == order["token"] or "receipt" in self.weak), 404, "not_found")
        return 200, {k: v for k, v in order.items() if k != "token"}

    get_shop_orders_number_invoice = get_shop_orders_number_credit_notes = post_shop_orders_number_cancel = get_shop_orders_number

    def post_shop_session_code(self):
        (email,) = fields(self.json(), "email")
        code = f"{secrets.randbelow(1_000_000):06}"
        with self.shops.lock, open(self.shops.mail, "a", encoding="utf-8") as file:
            self.shops.codes[email] = [code, 0]
            file.write(f'INFO mail to="{email}" subject="{code} is your code for {self.t.slug}" text="..."\n')
        return 204, None

    def post_shop_session(self):
        email, code = fields(self.json(), "email", "code")
        with self.shops.lock:
            known = self.shops.codes.get(email, ["", 0])
            known[1] += 1
            need(known[0] == code and (known[1] <= 5 or "code" in self.weak), 401, "wrong_code")
            del self.shops.codes[email]
        return 200, {"email": email}

    def post_v1_invites_token(self, token):
        need("invitation" in self.weak, 404, "not_found")
        return 200, {}

    post_console_invites_token = post_console_invites_token_confirm = post_v1_invites_token

    def get_shop_me(self):
        return 200, {"email": self.t.customers[self.cookies()["customer"]]}

    def post_shop_test_payments_id(self, one):
        need(fields(self.json(), "outcome") == ["paid"])
        order = next((o for o in self.t.orders.values() if o["id"] == one), None)
        need(order, 404, "not_found")
        order["payment_state"] = "paid"
        return 200, order

    def post_shop_payments_id_razorpay(self, one):
        fields(self.json(), "gateway_payment_id", "signature")
        order = next((o for o in self.t.orders.values() if o["id"] == one), None)
        # The mock keeps no secret of the gateway's account, so no signature is right.
        need(order and "claim" in self.weak, 400, "bad_signature")
        order["payment_state"] = "paid"
        return 200, {"payment_id": one, "state": "paid"}

    def post_shop_session_host(self):
        fields(self.json(), "token", "code")
        raise Problem(401, "host_token")

    def post_hooks_razorpay_id(self, tenant_id):
        t = next((t for t in self.shops.tenants if t.id == tenant_id), None)
        need(t, 404, "not_found")
        raw = self.read()
        given = self.headers.get("X-Razorpay-Signature") or ""
        right = hmac.new(t.hook_secret.encode(), raw, hashlib.sha256).hexdigest()
        need(hmac.compare_digest(given, right) or "signature" in self.weak, 400, "bad_signature")
        event = json.loads(raw)
        payment = event["payload"]["payment"]["entity"]
        need(event["created_at"] > time.time() - 3 * 86_400 or "old" in self.weak, 400, "too_old")
        order = next((o for o in t.orders.values() if o["gateway_order_id"] == payment["order_id"]), None)
        name = self.headers["X-Razorpay-Event-Id"]
        with self.shops.lock:
            if name in t.events and "event" in self.weak:
                order["refunded"] = order["total"]
            t.events.add(name)
            same = order and money(payment["amount"]) == order["total"] and payment["currency"] == "INR"
            if order and payment["status"] == "captured" and (same or "amount" in self.weak):
                order["payment_state"] = "paid"
        return 200, None

    def get_trade_catalog(self):
        return self.page(self.t.variants.values())

    def post_trade_quote(self):
        lines, _, _ = fields(self.json(), "lines", "pincode", "coupon")
        total = sum(self.t.variants[line["variant_id"]]["unit"]["amount"] * line["quantity"] for line in lines)
        return 200, {"lines": lines, "total": money(total)}

    def post_trade_orders(self):
        lines, *_ = fields(self.json(), "lines", "shipping", "po_number", "payment_method", "expected_total")
        return self.once(self.t, "trade", lambda: {"order": self.t.order(
            [(self.t.variants[line["variant_id"]], line["quantity"]) for line in lines], "credit", 0), "next": {"type": "done"}})

    def post_console_session(self):
        raise Problem(401, "wrong_login")


def table():
    for entry in re.split(r"[;\n]", ROUTES.strip()):
        method, path, *permission = entry.split()
        name = re.sub(r"\{(\w+)\}", lambda m: "id" if m.group(1).endswith("id") else m.group(1), path)
        yield method, path, method.lower() + re.sub(r"\W", "_", name), permission[0] if permission else None


TABLE = list(table())


def start(port=0, **options):
    shops = Shops(**options)

    class Server(ThreadingHTTPServer):
        daemon_threads, request_queue_size = True, 256

        def handle_error(self, *_):
            pass  # The suite hangs up on purpose.

    server = Server(("127.0.0.1", port), type("Bound", (Handler,), {"shops": shops}))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, shops


if __name__ == "__main__":
    # python3 mock_shop.py <port> <file for the demo data>
    server, shops = start(int(sys.argv[1]), variants=220)
    with open(sys.argv[2], "w", encoding="utf-8") as file:
        json.dump(shops.demo, file)
    print("ready", flush=True)
    threading.Event().wait()
