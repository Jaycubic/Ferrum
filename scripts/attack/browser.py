# SPDX-License-Identifier: AGPL-3.0-only
"""What a browser is told and what another site can make it do: T8, T11 and T15."""

import re
import uuid

from suite import CONSOLE, NotBuilt, attack, hold

EVIL = "https://evil.example.test"


@attack("T9 T11")
def headers_of_the_api(target):
    """Answers of the API cannot be taken for a page, and private ones are not stored"""
    reply = target.a.api("GET", f"/v1/stock/levels/{uuid.uuid4()}/{uuid.uuid4()}")
    hold(reply.header("content-type", ).startswith("application/json"), reply.header("content-type"))
    hold(reply.header("x-content-type-options") == "nosniff", "X-Content-Type-Options is missing")
    hold("no-store" in (reply.header("cache-control") or ""), "a private answer may be stored: Cache-Control has no no-store")
    for name in ("server", "x-powered-by"):
        hold(not reply.header(name), f"the header {name} tells what runs here")
    for path in ("/shop/cart", "/shop/me"):
        if target.routes.has(path):
            reply = target.a.call("GET", path)
            hold("no-store" in (reply.header("cache-control") or ""), f"{path} may be stored")


@attack("T8 T11", "/shop/info")
def headers_of_pages(target):
    """Pages carry a strict content policy, above all the checkout"""
    page = target.a.call("GET", "/", headers={"Accept": "text/html"})
    if page.status == 404 or "html" not in (page.header("content-type") or ""):
        raise NotBuilt("Lynerrum does not serve the web interface yet")
    hidden = target.a.call("GET", "/operator", headers={"Accept": "text/html"})
    hold(hidden.status == 404, f"the operator's page exists at a shop's address: {hidden}")
    for path in ("/", "/checkout", "/cart", "/desk", "/trade-desk", "/operator"):
        host = CONSOLE if path == "/operator" else target.a.host
        page = target.client.call("GET", path, host=host, headers={"Accept": "text/html"})
        hold(page.ok, f"there is no page to look at: {page}")
        policy = {p.split()[0]: p.split()[1:] for p in (page.header("content-security-policy") or "").split(";") if p.strip()}
        hold(policy, f"{path} has no Content-Security-Policy")
        scripts = policy.get("script-src", policy.get("default-src", ["*"]))
        weak = {"'unsafe-inline'", "'unsafe-eval'", "*", "https:", "http:", "data:"} & set(scripts)
        hold(not weak, f"{path} lets scripts in by {weak}")
        hold(policy.get("object-src", policy.get("default-src")) == ["'none'"], f"{path} allows plug-ins")
        hold(policy.get("base-uri") in (["'none'"], ["'self'"]), f"{path} has no base-uri")
        frames = policy.get("frame-ancestors")
        hold(frames and not {"*", "https:", "http:"} & set(frames), f"any site may frame {path}")
        hold("form-action" in policy, f"{path} may send forms anywhere")
        hold(page.header("x-content-type-options") == "nosniff", f"{path} has no nosniff")
        hold(page.header("referrer-policy") in ("no-referrer", "same-origin", "strict-origin", "strict-origin-when-cross-origin"),
             f"{path} has no Referrer-Policy: a receipt's token would go to other sites")


@attack("T15", "/shop/cart")
def cookie_flags(target):
    """Cookies cannot be read by scripts, sent without HTTPS or sent along by other sites"""
    replies = [target.a.call("PUT", f"/shop/cart/lines/{target.a.variants()[0]['id']}", body={"quantity": 1}, idempotency=False)]
    if target.routes.has("/v1/session"):
        who = target.a.need("staff")[0]
        replies.append(target.a.call("POST", "/v1/session", body={"email": who["email"], "password": who["password"]}, idempotency=False))
    for reply in replies:
        cookies = reply.all("set-cookie")
        hold(cookies, f"no cookie: {reply}")
        for cookie in cookies:
            name = cookie.split("=")[0]
            flags = {f.strip().lower() for f in cookie.split(";")[1:]}
            hold("httponly" in flags, f"scripts can read {name}")
            hold("secure" in flags, f"{name} travels without HTTPS")
            hold({"samesite=lax", "samesite=strict"} & flags, f"other sites send {name} along")
            hold(not any(f.startswith("domain=") for f in flags), f"{name} goes to other hosts of the domain")
            hold(len(cookie.split(";")[0].partition("=")[2]) >= 22, f"{name} is short enough to guess")


@attack("T15", "/shop/cart")
def planted_cookie(target):
    """A cookie that Lynerrum did not make is not taken over"""
    real = target.a.cart(target.a.variants()[0])[1]
    name = real.split("=")[0]
    planted = f"{name}=planted-{'x' * 40}"
    reply = target.a.call("PUT", f"/shop/cart/lines/{target.a.variants()[0]['id']}", body={"quantity": 1}, cookie=planted, idempotency=False)
    if reply.ok:
        hold(reply.cookie() and reply.cookie() != planted, "an attacker can choose the cookie of a visitor")
    hold(not target.a.call("GET", "/shop/cart", cookie=planted).json.get("lines"), "the planted cookie opens a cart")
    other = target.b.call("GET", "/shop/cart", cookie=real)
    hold(other.refused or not other.json.get("lines"), "shop B opens shop A's cart")


@attack("T15", "/v1/session", "/v1/categories")
def cross_site(target):
    """Another site cannot use the browser of signed-in staff"""
    cookie, category = target.staff(), {"parent_id": None, "slug": "made-by-evil", "name": "x", "position": 0}
    for headers in ({"Origin": EVIL, "Sec-Fetch-Site": "cross-site"}, {"Origin": EVIL}, {"Origin": "null"},
                    {"Origin": EVIL, "Content-Type": "text/plain"}, {"Sec-Fetch-Site": "cross-site"},
                    {"Origin": f"https://{target.a.host}.evil.example.test"}):
        reply = target.a.call("POST", "/v1/categories", body=category, cookie=cookie, headers=headers)
        hold(reply.refused, f"a request with {headers} was carried out")
    listed = target.a.call("GET", "/v1/categories", cookie=cookie)
    hold(listed.ok and "made-by-evil" not in listed.text, "another site made a category")
    # The same request from the shop itself works, so it was the origin that counted.
    own = target.a.call("POST", "/v1/categories", body={**category, "slug": "made-by-staff"}, cookie=cookie,
                        headers={"Origin": f"https://{target.a.host}", "Sec-Fetch-Site": "same-origin"})
    hold(own.ok, f"staff cannot work from their own page: {own}")
    target.a.api("DELETE", f"/v1/categories/{own.json['id']}")


@attack("T10")
def open_cors(target):
    """No other site may read answers, least of all with cookies"""
    for path in ("/v1/session", "/v1/products", "/shop/me", "/shop/cart", "/openapi.json"):
        for method in ("GET", "OPTIONS"):
            reply = target.a.call(method, path, headers={
                "Origin": EVIL, "Access-Control-Request-Method": "PUT", "Access-Control-Request-Headers": "authorization"})
            allowed = reply.header("access-control-allow-origin")
            hold(allowed not in (EVIL, "null"), f"{path} lets {EVIL} read")
            hold(not (allowed == "*" and reply.header("access-control-allow-credentials")), f"{path} lets everyone read with cookies")


@attack("T1", "/shop/info")
def host_header(target):
    """Only the Host of a known shop opens a shop, and other headers do not change it"""
    a, b, client = target.a, target.b, target.client
    name = a.call("GET", "/shop/info").json
    hold(name, "the shop has no information")
    for host in ("evil.example.test", "", f"{a.host}.evil.example.test", f"evil.example.test/{a.host}", f"{a.host}@evil.example.test",
                 f"{a.host}, {b.host}", "' OR 1=1", "x" * 300):
        reply = client.call("GET", "/shop/info", host=host or " ")
        hold(reply.refused, f"the host `{host[:40]}` opened a shop")
    for header in ("X-Forwarded-Host", "X-Host", "X-Original-Host", "Forwarded", "X-Tenant-Id", "X-Original-URL"):
        reply = a.call("GET", "/shop/info", headers={header: f"host={b.host}" if header == "Forwarded" else b.host})
        hold(reply.json == name, f"the header {header} changed the shop")
    reply = client.call("GET", "/shop/info", headers={"Host": [a.host, b.host]})
    hold(reply.refused or reply.json == name, "the second Host header won")
    if target.routes.has("/v1/staff"):
        reply = client.call("POST", "/v1/staff", host="evil.example.test", key=a.key, body={
            "email": f"new-{uuid.uuid4().hex[:8]}@example.test", "name": "New", "permissions": ["catalog:read"]})
        hold("evil.example.test" not in reply.text, "an invitation points to the attacker's host")


@attack("T15", "/v1/session")
def signed_out(target):
    """After signing out, the old cookie is worthless"""
    who = target.a.need("staff")[0]
    reply = target.a.call("POST", "/v1/session", body={"email": who["email"], "password": who["password"]}, idempotency=False)
    hold(reply.ok, reply)
    cookie = reply.cookie()
    hold(target.a.call("GET", "/v1/session", cookie=cookie).ok, "the new session does not work")
    hold(target.a.call("DELETE", "/v1/session", cookie=cookie).ok, "signing out failed")
    hold(target.a.call("GET", "/v1/session", cookie=cookie).status == 401, "the old cookie still works")
