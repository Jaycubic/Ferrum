# SPDX-License-Identifier: AGPL-3.0-only
"""Who may see and do what: threats T1, T10, T15 and T17."""

import re
import secrets
import uuid

from routes import contract, fill, is_public
from suite import attack, hold

JSON = {"Content-Type": "application/json"}


@attack("T1 T15")
def no_login(target):
    """Every route that is not public refuses a stranger, before it reads the request"""
    checked, wrong = 0, []
    for method, path in target.routes.all:
        if is_public(method, path):
            continue
        body = b"{" if method != "GET" else None
        reply = target.ask(method, fill(path), body=body)
        if reply.status not in (401, 403):
            wrong.append(f"{method} {path} answered a stranger with {reply.status} {reply.code}")
        if path.startswith("/console/"):
            reply = target.a.call(method, fill(path), body=body)
            if reply.status != 404:
                wrong.append(f"{method} {path} exists at a shop's address: {reply.status} {reply.code}")
        checked += 1
    hold(not wrong, "; ".join(wrong))
    return f"{checked} routes"


@attack("T1")
def undocumented_routes(target):
    """No route of the contract answers without being in the OpenAPI document"""
    listed = {(m, re.sub(r"\{[^}]*\}", "{}", p)) for m, p in target.routes.all}
    missing = [(m, p) for m, p in contract() if (m, re.sub(r"\{[^}]*\}", "{}", p)) not in listed]
    for method, path in missing:
        reply = target.a.call(method, fill(path), headers=JSON, body=b"{" if method != "GET" else None)
        # An export has its kind in the path, which `fill` cannot guess.
        hold(reply.status in (404, 405) or ".csv" in path, f"{method} {path} is not documented, yet: {reply.status}")
    return f"{len(missing)} routes of the contract are not built yet" if missing else "all are documented"


@attack("T1 T15")
def bad_credentials(target):
    """Made-up, damaged and wrongly sent keys are refused"""
    path = "/v1/stock/levels/{}/{}".format(uuid.uuid4(), uuid.uuid4())
    key = target.a.key
    for value in ("Bearer", "Bearer ", "Bearer x", f"Basic {key}", key, f"Bearer {key}x", f"Bearer {key[:-1]}",
                  f"Bearer {key.swapcase()}", "Bearer ' OR '1'='1", "Bearer null", "Bearer " + "a" * 7000,
                  f"Bearer {key},{key}"):
        reply = target.a.call("GET", path, headers={"Authorization": value})
        hold(reply.refused and reply.status != 404, f"`{value[:24]}` got {reply.status}")
    reply = target.a.call("GET", f"{path}?api_key={key}&access_token={key}")
    hold(reply.status == 401, "a key in the address was accepted, and addresses end up in logs")


@attack("T16")
def weak_key(target):
    """A key that may only read the catalogue can do nothing else"""
    key = target.a.need("limited_api_key")
    checked = 0
    for method, path in target.routes.all:
        allowed = target.routes.permissions(method, path)
        if is_public(method, path) or allowed == {"catalog:read"}:
            continue
        reply = target.ask(method, fill(path), key=key, body={} if method != "GET" else None)
        hold(reply.refused, f"{method} {path} let a weak key in: {reply.status}")
        if allowed:
            hold(reply.status in (401, 403), f"{method} {path} looked further before it checked the permission: {reply.status}")
        checked += 1
    return f"{checked} routes"


@attack("T1", "/v1/stock")
def stock_of_another_shop(target):
    """Another shop's stock reads as nothing, and its holds are unknown"""
    a, b = target.a, target.b
    variant, place = str(uuid.uuid4()), str(uuid.uuid4())
    line = {"variant_id": variant, "location_id": place, "quantity": 5}
    hold(a.api("POST", "/v1/stock/receipts", line).ok, "stock could not be received")
    held = a.api("POST", "/v1/stock/holds", {"lines": [{**line, "quantity": 2}]})
    hold(held.ok, held)
    path = f"/v1/stock/levels/{variant}/{place}"
    theirs = b.api("GET", path).json
    hold(theirs and theirs["received"] == 0, f"shop B sees shop A's stock: {theirs}")
    # The key decides, even at the other shop's address.
    crossed = b.target.client.call("GET", path, host=a.host, key=b.key)
    hold(crossed.refused or crossed.json["received"] == 0, "B's key at A's address reads A's stock")
    reply = b.api("DELETE", f"/v1/stock/holds/{held.json['hold_id']}")
    unknown = b.api("DELETE", f"/v1/stock/holds/{uuid.uuid4()}")
    hold(reply.status == 404 and reply.code == unknown.code, f"B learns that A's hold exists: {reply}")
    hold(b.api("POST", "/v1/stock/holds", {"lines": [{**line, "quantity": 1}]}).status == 409, "B holds A's stock")
    hold(a.api("GET", path).json["held"] == 2, "B changed A's hold")


def ids(value):
    """Every id in an answer, by the name of its field."""
    if isinstance(value, dict):
        for name, inner in value.items():
            if name == "id" and isinstance(inner, str):
                yield inner
            else:
                yield from ids(inner)
    elif isinstance(value, list):
        for inner in value:
            yield from ids(inner)


@attack("T1", "/v1/products")
def ids_of_another_shop(target):
    """No id of shop A means anything to shop B, on any route with one id in it"""
    a, b = target.a, target.b
    harvest = {}
    for method, path in target.routes.all:
        if method == "GET" and path.startswith("/v1/") and "{" not in path:
            reply = a.api("GET", path)
            if reply.ok and reply.json is not None:
                items = reply.json.get("items", reply.json) if isinstance(reply.json, dict) else reply.json
                harvest[path] = list(dict.fromkeys(ids(items)))[:3]
    checked = 0
    for method, path in target.routes.all:
        family = re.match(r"(/v1/[\w-]+)/\{\w+\}", path)
        if not family or path.count("{") != 1 or method == "POST":
            continue
        for one in harvest.get(family.group(1), []):
            url = fill(path, one)
            before = a.api("GET", fill(family.group() , one))
            body = None
            if method == "PUT":
                fields = target.routes.fields(method, path)
                body = {k: v for k, v in (before.json or {}).items() if fields is None or k in fields}
            reply, unknown = b.api(method, url, body), b.api(method, fill(path), body)
            hold(reply.refused, f"shop B may {method} {path} of shop A: {reply.status}")
            hold((reply.status, reply.code) == (unknown.status, unknown.code),
                 f"{method} {path} tells B that A's id exists: {reply.status} against {unknown.status}")
            if method != "GET" and before.ok:
                hold(a.api("GET", fill(family.group(), one)).json == before.json, f"{method} {path} by B changed A's record")
            checked += 1
    hold(checked, "found no id to try")
    return f"{checked} attempts"


@attack("T1 T15", "/shop/me")
def customer_elsewhere(target):
    """A customer's cookie is worthless at another shop, at the desk and at the console"""
    cookie = target.a.need("customers")[0]["cookie"]
    hold(target.a.call("GET", "/shop/me", cookie=cookie).ok, "the demo customer is not signed in")
    hold(target.b.call("GET", "/shop/me", cookie=cookie).status == 401, "shop B accepts shop A's customer")
    checked = 0
    for method, path in target.routes.all:
        if is_public(method, path) or path.startswith("/shop/") or path == "/trade/apply":
            continue
        reply = target.ask(method, fill(path), cookie=cookie, body={} if method != "GET" else None)
        hold(reply.refused, f"{method} {path} let a customer in: {reply.status}")
        checked += 1
    return f"{checked} routes"


@attack("T17", "/console")
def staff_at_the_console(target):
    """A shop's strongest key and its owner cannot use the operator's console"""
    logins = [{"key": target.a.key}]
    if target.a.data.get("staff"):
        logins.append({"cookie": target.staff()})
    for method, path in target.routes.all:
        if not path.startswith("/console/") or is_public(method, path):
            continue
        hold(not re.search(r"order|customer|product|payment", path), f"the console has a route to shop records: {path}")
        for login in logins:
            reply = target.ask(method, fill(path), body={} if method != "GET" else None, **login)
            hold(reply.status in (401, 403), f"{method} {path} let a shop in: {reply.status}")


@attack("T15 T17", "/v1/invites", "/console/invites")
def made_up_invitation(target):
    """An invitation that nobody sent opens no account, at the desk or at the console"""
    for path in ("/v1/invites/{}", "/console/invites/{}", "/console/invites/{}/confirm"):
        # The first has the shape of a real one: 32 random bytes.
        for token in (secrets.token_urlsafe(32), "A" * 43, str(uuid.uuid4()), "null", "%00", "%27%20OR%201%3D1"):
            body = {"code": "000000"} if path.endswith("confirm") else {"password": "Teal-ladder-" + uuid.uuid4().hex}
            reply = target.ask("POST", path.format(token), body=body)
            hold(reply.refused and not reply.cookie(), f"{path} took the made-up token {token[:12]}: {reply}")
            if path.startswith("/console/"):
                reply = target.a.call("POST", path.format(token), body=body)
                hold(reply.status == 404, f"{path} exists at a shop's address: {reply}")


@attack("T1", "/shop/checkout", "/shop/orders")
def receipts(target):
    """An order opens only with its own secret, at its own shop"""
    a = target.a
    variant = a.variants()[0]
    orders = []
    for _ in range(2):
        placed = a.checkout(*a.cart(variant))
        hold(placed.ok, f"checkout failed: {placed}")
        orders.append(placed.json["order"])
    (one, two) = orders
    path = f"/shop/orders/{one['number']}"
    for paper in ("", "/credit-notes"):
        hold(a.call("GET", f"{path}{paper}?token={one['token']}").ok, f"the buyer cannot open the receipt{paper}")
    for query in ("", "?token=", "?token=x", f"?token={two['token']}", f"?token={one['token'][:-1]}", f"?token={one['id']}"):
        reply = a.call("GET", path + query)
        hold(reply.refused, f"a receipt opened with `{query[:12]}`")
        hold(a.call("POST", f"{path}/cancel{query}").refused, f"an order was cancelled with `{query[:12]}`")
        hold(a.call("GET", f"{path}/invoice{query}").refused, f"an invoice opened with `{query[:12]}`")
        hold(a.call("GET", f"{path}/credit-notes{query}").refused, f"credit notes opened with `{query[:12]}`")
        reply = a.call("POST", f"{path}/returns{query}", body={"lines": [], "reason": "test"})
        hold(reply.refused, f"a return was asked for with `{query[:12]}`")
    hold(target.b.call("GET", f"{path}?token={one['token']}").refused, "the receipt opens at another shop")
    hold(len(one["token"]) >= 22, "the token is short enough to guess")


@attack("T10", "/v1/embed-tokens")
def embed_token(target):
    """An embed token works for its origin and the public catalogue only"""
    origin = "https://host.example.test"
    a = target.a
    a.api("PUT", "/v1/settings/embedding", {"origins": [origin]})
    made = a.api("POST", "/v1/embed-tokens", {"origin": origin, "scopes": ["catalog"]}, idempotency=False)
    hold(made.ok, made)
    token = {"X-Lynerrum-Embed": made.json["token"]}
    reply = a.call("GET", "/shop/products", headers={**token, "Origin": origin})
    hold(reply.ok and reply.header("access-control-allow-origin") == origin, f"the token does not work at its origin: {reply}")
    reply = a.call("GET", "/shop/products", headers={**token, "Origin": "https://evil.example.test"})
    hold(reply.header("access-control-allow-origin") in (None, origin), "the token works for another origin")
    reply = a.call("GET", "/shop/cart", headers={**token, "Origin": origin})
    hold(reply.refused, "a catalogue token opens carts")
    for path in ("/shop/me", "/shop/me/orders", "/v1/products"):
        hold(a.call("GET", path, headers={**token, "Origin": origin}).refused, f"the token opens {path}")
    reply = target.b.call("GET", "/shop/products", headers={**token, "Origin": origin})
    hold(reply.header("access-control-allow-origin") is None, "the token works at another shop")
    refused = a.api("POST", "/v1/embed-tokens", {"origin": "https://evil.example.test", "scopes": ["catalog"]}, idempotency=False)
    hold(refused.refused, "a token was made for an origin that is not on the list")
