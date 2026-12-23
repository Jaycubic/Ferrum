# SPDX-License-Identifier: AGPL-3.0-only
"""What the server says it has, and what the contract says it should have."""

import re
import uuid
from pathlib import Path

CONTRACT = Path(__file__).resolve().parents[2] / "clients/ts/src/contract.ts"
METHODS = r"(?:GET|POST|PUT|PATCH|DELETE)"
ROUTE = re.compile(
    rf"({METHODS}(?:\s*[/,]\s*{METHODS})*)\s+(/(?:v1|shop|trade|console|hooks)\b[^\s?;,)]*)")

# Routes that anyone may call. Everything else must ask who is there first.
PUBLIC = [
    ("GET", r"/health/(live|ready)"),
    ("GET", r"/openapi\.json"),
    ("GET", r"/media/.*"),
    ("GET", r"/shop/(info|quote-key|delivery|products|products/\{\w+\}|products/\{\w+\}/reviews)"),
    ("*", r"/shop/cart(/.*)?"),
    ("POST", r"/shop/(session|session/code|checkout)"),
    ("DELETE", r"/shop/session"),
    # These need the secret token of the order, which has an attack of its own.
    ("*", r"/shop/orders/\{\w+\}(/(cancel|returns|invoice|credit-notes))?"),
    ("POST", r"/shop/test-payments/\{\w+\}"),
    # These need a signature of the gateway or of the host, which `made_up_claims` attacks.
    ("POST", r"/shop/payments/\{\w+\}/razorpay"),
    ("POST", r"/shop/session/host"),
    ("POST", r"/hooks/.*"),
    ("POST", r"/v1/session"),
    ("DELETE", r"/v1/session"),
    ("POST", r"/v1/invites/\{\w+\}"),
    ("POST", r"/console/(session|signup)"),
    # These need the secret token of the invitation, which has an attack of its own.
    ("POST", r"/console/invites/\{\w+\}(/confirm)?"),
    ("DELETE", r"/console/session"),
    # Pages and files of the web interface.
    ("GET", r"/(?!v1/|shop/|trade/|console/|hooks/).*"),
]


def is_public(method, path):
    return any(m in ("*", method) and re.fullmatch(p, path) for m, p in PUBLIC)


def fill(path, value=None):
    """Puts an id in every place of a path. A random one, unless told otherwise."""
    return re.sub(r"\{[^}]*\}", lambda _: value or str(uuid.uuid4()), path)


class Routes:
    def __init__(self, document):
        self.document = document
        self.all = sorted(
            (method.upper(), path)
            for path, item in document["paths"].items()
            for method in item if method in ("get", "post", "put", "patch", "delete"))

    def has(self, family):
        return any(path == family or path.startswith(family.rstrip("/") + "/") for _, path in self.all)

    def permissions(self, method, path):
        """The permissions a route names, or None if it names no kind of login."""
        security = self.document["paths"][path][method.lower()].get("security")
        if security is None:
            return None
        return {scope for way in security for scopes in way.values() for scope in scopes}

    def fields(self, method, path):
        """The names of the fields a route's JSON body may have, or None."""
        body = self.document["paths"][path][method.lower()].get("requestBody", {})
        schema = body.get("content", {}).get("application/json", {}).get("schema", {})
        if "$ref" in schema:
            schema = self.document["components"]["schemas"].get(schema["$ref"].rsplit("/", 1)[1], {})
        return set(schema["properties"]) if "properties" in schema else None


def contract():
    """Every (method, path) that contract.ts names in its comments."""
    found = set()
    for line in CONTRACT.read_text(encoding="utf-8").splitlines():
        comment = line.partition("//")[2]
        for methods, path in ROUTE.findall(comment):
            path = path.rstrip("*.,")
            for method in re.findall(METHODS, methods):
                found.add((method, path))
    return sorted(found)
