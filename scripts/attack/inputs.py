# SPDX-License-Identifier: AGPL-3.0-only
"""Hostile requests, addresses and files: threats T7, T9, T12 and T18."""

import csv
import io
import re
import socket
import uuid

from suite import NotBuilt, attack, hold

RECEIPTS = "/v1/stock/receipts"


def receipt(**more):
    return {"variant_id": str(uuid.uuid4()), "location_id": str(uuid.uuid4()), "quantity": 1, **more}


@attack("T7", RECEIPTS)
def oversized_body(target):
    """A body that is too large is refused, whether or not it says how large it is"""
    a = target.a
    big = b'{"variant_id":"' + b"a" * 2_000_000 + b'"}'
    chunk = b"10000\r\n" + b"a" * 0x10000 + b"\r\n"
    tries = {
        "two megabytes": (413, big, {}),
        "a body without a size": (413, chunk * 30 + b"0\r\n\r\n", {"Content-Length": None, "Transfer-Encoding": "chunked"}),
        "a stranger's body": (401, big, {"Authorization": "Bearer x"}),
    }
    for name, (status, body, headers) in tries.items():
        try:
            reply = a.api("POST", RECEIPTS, body, headers=headers)
        except OSError:
            continue  # Hanging up in the middle is a refusal too.
        hold(reply.status == status, f"{name}: {reply}")
    hold(a.call("GET", "/health/live").ok, "Lynerrum did not survive a large body")


@attack("T7", RECEIPTS)
def two_lengths(target):
    """A request with two lengths is refused, because a proxy might read it another way"""
    body = b"0\r\n\r\nGET /shop/me HTTP/1.1\r\nHost: x\r\n\r\n"
    try:
        reply = target.a.api("POST", RECEIPTS, body, headers={"Transfer-Encoding": "chunked", "Content-Length": str(len(body))})
        hold(reply.refused, reply)
        reply = target.a.api("POST", RECEIPTS, body, headers={"Content-Length": ["5", str(len(body))]})
        hold(reply.refused, reply)
    except OSError:
        pass  # Hanging up is a refusal too.


@attack("T7", RECEIPTS)
def strange_json(target):
    """Nested, repeated, unknown and mistyped JSON is refused without an accident"""
    a, line = target.a, receipt()
    text = str(line).replace("'", '"')
    cases = {
        "ten thousand lists": b"[" * 10_000 + b"]" * 10_000,
        "ten thousand objects": b'{"a":' * 10_000 + b"1" + b"}" * 10_000,
        "a list": b"[]", "nothing": b"", "null": b"null", "not UTF-8": b'{"variant_id":"\xff\xfe"}',
        "a field twice": (text[:-1] + ', "quantity": 9}').encode(),
        "an unknown field": {**line, "tenant_id": target.b.id},
        "a prototype": {**line, "__proto__": {"admin": True}},
        "a type": {**line, "$type": "System.Object"},
        "a NUL": {**line, "variant_id": "\0"},
        "an object as id": {**line, "variant_id": {"$ne": None}},
        "text after the end": (text + "{}").encode(),
    }
    for name, body in cases.items():
        reply = a.api("POST", RECEIPTS, body)
        hold(reply.refused, f"{name}: {reply}")
    reply = a.api("POST", RECEIPTS, line, headers={"Content-Encoding": "gzip"})
    hold(reply.refused or reply.ok, reply)


@attack("T7")
def strange_addresses(target):
    """Paths out of the web folder and broken queries give nothing away"""
    for path in ("/../../../../etc/passwd", "/media/../../../../etc/passwd", "/media/..%2f..%2f..%2fetc%2fpasswd",
                 "/assets/%2e%2e/%2e%2e/%2e%2e/etc/passwd", "/media/%00", "/%c0%ae%c0%ae/etc/passwd", "//etc/passwd",
                 "/..\\..\\etc\\passwd", "/.env", "/.git/config", "/Cargo.toml", "/proc/self/environ", "/%"):
        reply = target.a.call("GET", path)
        hold("root:" not in reply.text and "LYNERRUM_" not in reply.text and "[core]" not in reply.text
             and "[workspace]" not in reply.text, f"{path} gave a file away")
        hold(reply.status < 500, reply)
    # Every list, with values nobody should send.
    for method, path in target.routes.all:
        if method == "GET" and "{" not in path and path.startswith(("/v1/", "/shop/")):
            for query in ("limit=0", "limit=-1", "limit=101", "limit=99999999999999999999", "limit=x", "after=%00",
                          "after=garbage", "q=%27%20OR%201%3D1--", "q=%25%25%25", "q=" + "a" * 5000, "q=%ff",
                          "sort=id;drop", "min=-1&max=x", "from=x&to=9999-99-99", "month=2026-13"):
                reply = target.a.api("GET", f"{path}?{query}")
                hold(reply.status < 500, f"{path}?{query[:30]}: {reply.status}")
                items = reply.json.get("items") if reply.ok and isinstance(reply.json, dict) else None
                hold(items is None or len(items) <= 100, f"{path}?{query[:30]} gave {len(items or [])} rows")


@attack("T9", "/v1/products", "/shop/products")
def stored_script(target):
    """A script in a product, a theme or a picture never reaches a shopper's browser"""
    script = "<script>alert('lynerrum-attack')</script>"
    a = target.a
    product, made = new_product(target, script)
    if made.ok:
        page = a.call("GET", f"/p/{made.json['slug']}", headers={"Accept": "text/html"})
        hold(page.status == 404 or "lynerrum-attack" in page.text, "the page does not show the product, so this proves nothing")
        hold("<script>alert(" not in page.text, "the shop's page contains the product's script")
        # In a JSON block, "</script>" would end the block and start the attack.
        hold("alert('lynerrum-attack')</script>" not in page.text, "the page's data can break out of its script block")
        a.api("DELETE", f"/v1/products/{made.json['id']}")
    for block in ({"type": "html", "text": script}, {"type": "paragraph", "html": script}):
        reply = a.api("POST", "/v1/products", {**product, "slug": uuid.uuid4().hex, "description": [block]})
        hold(reply.refused, f"a description of the kind {block} was accepted")
    files = {
        "an SVG with a script": b'<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>',
        "HTML that says it is a PNG": b"\x89PNG\r\n\x1a\n" + script.encode(),
        "a GIF that is a script": b"GIF89a/*" + b"\0" * 40 + b"*/=1;alert(1)",
        "a PNG of 60,000 by 60,000": b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\xea`\0\0\xea`\x08\x06\0\0\0" + b"\0" * 30,
    }
    if target.routes.has("/v1/media"):
        for name, body in files.items():
            for kind in ("image/png", "image/svg+xml", "text/html"):
                reply = a.api("POST", "/v1/media?alt=x", body, headers={"Content-Type": kind})
                hold(reply.refused, f"{name} was accepted as {kind}")
    if target.routes.has("/v1/settings/shop"):
        now = a.api("GET", "/v1/settings/shop").json
        for change in ({"accent": "red;}body{display:none"}, {"accent": "url(//evil.example.test)"},
                       {"font": "</style><script>"}, {"radius": "1px;color:red"}):
            reply = a.api("PUT", "/v1/settings/shop", {**now, "theme": {**now["theme"], **change}})
            hold(reply.refused, f"the theme accepted {change}")
        sections = [{"type": "hero", "title": "x", "text": "x", "media_id": None, "link": "javascript:alert(1)", "link_label": "x"}]
        hold(a.api("PUT", "/v1/settings/shop", {**now, "home": sections}).refused, "a link may run a script")


@attack("T18", "/v1/exports", "/v1/products")
def spreadsheet_formula(target):
    """A product called `=...` is only text in an exported spreadsheet"""
    titles = ['=HYPERLINK("http://evil.example.test","x")', "+1+1", "-1+1", "@SUM(1,1)", "\t=1+1"]
    made = [m.json for m in (new_product(target, title)[1] for title in titles) if m.ok]
    if not made:
        raise NotBuilt("no product with such a title can be made")
    who = target.a.need("staff")[0]
    cookie = target.staff()
    target.a.call("POST", "/v1/session/fresh", cookie=cookie, body={"password": who["password"]}, idempotency=False)
    reply = target.a.call("GET", "/v1/exports/products.csv", cookie=cookie)
    hold(reply.ok, f"the export failed: {reply}")
    cells = [cell for row in csv.reader(io.StringIO(reply.text)) for cell in row]
    live = [c for c in cells if c[:1] in "=+-@\t\r" and c and not re.fullmatch(r"[+-]?\d+(\.\d+)?", c)]
    hold(not live, f"a spreadsheet would run {live[:1]}")
    hold(any("HYPERLINK" in c for c in cells), "the products are not in the export, so this proves nothing")
    for product in made:
        target.a.api("DELETE", f"/v1/products/{product['id']}")


@attack("T12", "/v1/webhooks")
def inside_address(target):
    """A webhook cannot be aimed at the server itself or its network"""
    a, connections = target.a, []
    with socket.create_server(("127.0.0.1", 0)) as trap:
        trap.settimeout(2)
        port = trap.getsockname()[1]
        aims = [f"http://127.0.0.1:{port}/", f"https://127.0.0.1:{port}/", f"https://localhost:{port}/", f"https://LOCALHOST.:{port}/",
                f"https://2130706433:{port}/", f"https://0x7f.1:{port}/", f"https://127.1:{port}/", f"https://0177.0.0.1:{port}/",
                f"https://[::1]:{port}/", f"https://[::ffff:127.0.0.1]:{port}/", f"https://0.0.0.0:{port}/",
                f"https://user:pass@127.0.0.1:{port}/", "https://169.254.169.254/latest/meta-data/", "https://10.0.0.1/",
                "https://192.168.0.1/", "https://172.16.0.1/", "https://100.64.0.1/", "https://[fd00::1]/", "https://[fe80::1]/",
                "http://example.com/", "ftp://example.com/", "file:///etc/passwd", "gopher://127.0.0.1:5432/_x", "//example.com", ""]
        accepted = []
        for url in aims:
            made = a.api("POST", "/v1/webhooks", {"url": url, "events": ["order.placed"], "active": True})
            hold(made.status < 500, f"{url}: {made}")
            if made.ok:
                accepted.append(url)
                hook = made.json.get("webhook", made.json)["id"]
                tried = a.api("POST", f"/v1/webhooks/{hook}/test")
                # "Connection refused" against "timed out" would map the network.
                hold(not re.search(r"refused|timed out|unreachable|ssh|html", tried.text, re.I), f"the test tells what it found: {tried.text[:80]}")
                a.api("DELETE", f"/v1/webhooks/{hook}")
        try:
            connection, where = trap.accept()
            connection.close()
            connections.append(where)
        except TimeoutError:
            pass
    hold(not connections, f"Lynerrum connected to its own machine for one of {accepted}")
    plain = [url for url in accepted if not url.startswith("https://")]
    hold(not plain, f"addresses without HTTPS were accepted: {plain}")
    return f"{len(accepted)} of {len(aims)} addresses are refused only when used" if accepted else f"{len(aims)} addresses refused"


def new_product(target, title):
    """Tries to make a product. Returns what was sent and the answer."""
    product = {
        "slug": "attack-" + uuid.uuid4().hex[:12], "title": title, "brand": None, "category_ids": [], "attributes": [["Material", title]],
        "description": [{"type": "paragraph", "text": title}], "state": "active", "hsn": "6109", "tax_class": "standard",
        "country_of_origin": "IN", "maker": None, "media_ids": [],
        "variants": [{"sku": "ATTACK-" + uuid.uuid4().hex[:8], "title": "One", "options": {}, "barcode": None,
                      "weight_grams": None, "pack_size": 1, "active": True}]}
    return product, target.a.api("POST", "/v1/products", product)
