# SPDX-License-Identifier: AGPL-3.0-only
"""How an attack is written down, and what each one is given."""

import json
import re
import time
import uuid
from types import SimpleNamespace

from client import Client
from routes import Routes

ATTACKS = []
# The console answers only at its own name, which with-lynerrum.sh sets.
CONSOLE = "console.localhost"


class Broken(Exception):
    """The attack worked."""


class NotBuilt(Exception):
    """There is nothing to attack yet."""


def attack(threats, *families):
    """`families`: the attack waits until the server has routes under each of them."""

    def register(run):
        ATTACKS.append(SimpleNamespace(
            name=run.__name__, title=run.__doc__.strip(), threats=threats, families=families, run=run))
        return run

    return register


def hold(condition, message):
    """The defence must hold."""
    if not condition:
        raise Broken(str(message))


class Shop:
    """One demo shop and the ways to call it."""

    def __init__(self, target, data):
        self.target, self.data = target, data
        self.id, self.host, self.key = data["id"], data["host"], data["api_key"]

    def call(self, method, path, **options):
        return self.target.client.call(method, path, host=self.host, **options)

    def api(self, method, path, body=None, **options):
        return self.call(method, path, key=self.key, body=body, **options)

    def need(self, name):
        """Something from the demo data. Missing is an error, unless the shops are empty."""
        value = self.data
        for part in name.split("."):
            value = value.get(part) if isinstance(value, dict) else None
        if value:
            return value
        if self.target.demo.get("minimal"):
            raise NotBuilt("`lynerrum demo` does not exist yet")
        raise Broken(f"the demo data has no `{name}`: see docs/operations/demo-data.md")

    def variants(self):
        return [v for product in self.need("products") for v in product["variants"]]

    def cart(self, variant, quantity=1, coupon=None):
        """A new visitor with something in the cart. Returns the cart and its cookie."""
        reply = self.call("PUT", f"/shop/cart/lines/{variant['id']}",
                          body={"quantity": quantity * variant.get("pack_size", 1)}, idempotency=False)
        hold(reply.ok, f"a visitor cannot fill a cart: {reply}")
        cookie = reply.cookie()
        hold(cookie, "the cart came without a cookie")
        if coupon:
            reply = self.call("PUT", "/shop/cart/coupon", body={"code": coupon}, cookie=cookie, idempotency=False)
            hold(reply.ok, f"the coupon was not accepted: {reply}")
        return reply.json, cookie

    def checkout(self, cart, cookie, *, total=None, idempotency=True, **more):
        address = {"name": "Asha Example", "phone": "+919000000000", "line1": "1 Test Street", "line2": None,
                   "city": "Example", "state_code": self.need("state_code"), "pincode": self.need("pincode")}
        body = {"email": f"buyer-{uuid.uuid4().hex[:8]}@example.test", "shipping": address, "billing": None,
                "gstin": None, "payment_method": "cod", "expected_total": total or cart["quote"]["total"], **more}
        return self.call("POST", "/shop/checkout", body=body, cookie=cookie, idempotency=idempotency)


class Target:
    """The server under attack."""

    def __init__(self, base, demo, log=None, mail=None):
        self.client = Client(base)
        self.demo, self.log, self.mail = demo, log, mail
        self.a, self.b = (Shop(self, tenant) for tenant in demo["tenants"][:2])
        self.routes = Routes(self.client.call("GET", "/openapi.json").json)
        self._staff = None

    def ask(self, method, path, **options):
        """Calls a route where it lives: at the console, or at shop A."""
        host = CONSOLE if path.startswith("/console/") else self.a.host
        return self.client.call(method, path, host=host, **options)

    def code_for(self, email):
        """The sign-in code that was mailed. The worker sends mail every ten seconds."""
        if not self.mail:
            raise NotBuilt("no file with the mail was given")
        for _ in range(120):
            with open(self.mail, encoding="utf-8", errors="replace") as file:
                found = re.findall(rf'to="{re.escape(email)}" subject="(\d{{6}}) ', file.read())
            if found:
                return found[-1]
            time.sleep(0.5)
        raise Broken("no mail with a sign-in code came within a minute")

    def staff(self):
        """The cookie of a member of staff who has just signed in."""
        if not self._staff:
            who = self.a.need("staff")[0]
            reply = self.a.call("POST", "/v1/session", idempotency=False,
                                body={"email": who["email"], "password": who["password"]})
            hold(reply.ok and reply.cookie(), f"staff cannot sign in: {reply}")
            self._staff = reply.cookie()
        return self._staff


def total_of(money):
    return (money["amount"], money["currency"])


def load(path):
    with open(path, encoding="utf-8") as file:
        return json.load(file)
