# SPDX-License-Identifier: AGPL-3.0-only
"""Paying less, buying twice and selling what is not there: threats T3 to T6."""

import hashlib
import hmac
import json
import time
import uuid

from client import together
from suite import attack, hold, total_of

MADE_UP_AMOUNTS = (0, -1, 1.5, "1", None, True, 1e20, 4_294_967_297, 9_223_372_036_854_775_808, [1], {"amount": 1})


@attack("T3", "/v1/stock")
def stock_race(target):
    """Forty buyers ask for the last ten units at the same moment: exactly ten get one"""
    a, line = target.a, new_stock(target, 10)
    order = {"lines": [{**line, "quantity": 1}]}
    replies = together([lambda: a.api("POST", "/v1/stock/holds", order)] * 40)
    won = sum(r.status == 201 for r in replies)
    hold(all(r.status in (201, 409, 503) for r in replies), {r.status for r in replies})
    level = level_of(target, line)
    hold(won <= 10, f"{won} units were promised, and there are 10")
    hold(won == level["held"] and level["held"] + level["available"] == 10, f"{won} were promised, {level}")
    busy = sum(r.status == 503 for r in replies)
    hold(won == 10 or busy, f"only {won} of 10 units were sold")


@attack("T4", "/v1/stock")
def repeated_request(target):
    """The same request sent twenty times at once happens once"""
    a, line = target.a, new_stock(target, 50)
    key, order = str(uuid.uuid4()), {"lines": [{**line, "quantity": 3}]}
    replies = together([lambda: a.api("POST", "/v1/stock/holds", order, idempotency=key)] * 20)
    done = [r for r in replies if r.ok]
    hold(done and len({r.json["hold_id"] for r in done}) == 1, "a repeat made a second hold")
    hold(all(r.ok or r.status in (409, 503) for r in replies), {str(r) for r in replies})
    hold(level_of(target, line)["held"] == 3, f"repeats took more stock: {level_of(target, line)}")


@attack("T4", "/v1/stock")
def reused_key(target):
    """An Idempotency-Key is needed, fits one body only and belongs to one shop"""
    a, line = target.a, new_stock(target, 50)
    key, order = str(uuid.uuid4()), {"lines": [{**line, "quantity": 1}]}
    first = a.api("POST", "/v1/stock/holds", order, idempotency=key)
    hold(first.ok, first)
    other = a.api("POST", "/v1/stock/holds", {"lines": [{**line, "quantity": 2}]}, idempotency=key)
    hold(other.status == 409, f"another body with the same key: {other}")
    # Shop B has no such stock. If it gets an answer, the answer is shop A's.
    crossed = target.b.api("POST", "/v1/stock/holds", order, idempotency=key)
    hold(crossed.refused, "shop B got shop A's stored answer")
    for bad in (None, "", "short", "x" * 129, "with space in it", "line\tbreak--"):
        reply = a.api("POST", "/v1/stock/holds", order, idempotency=False, headers={"Idempotency-Key": bad})
        hold(reply.status == 400, f"the key {bad!r:.20} was accepted: {reply}")


@attack("T5", "/v1/stock")
def made_up_quantities(target):
    """Zero, negative, broken and enormous quantities of stock are refused"""
    a, line = target.a, new_stock(target, 5)
    for quantity in MADE_UP_AMOUNTS:
        for path, body in (("/v1/stock/receipts", {**line, "quantity": quantity}),
                           ("/v1/stock/holds", {"lines": [{**line, "quantity": quantity}]})):
            reply = a.api("POST", path, body)
            hold(reply.refused, f"quantity {quantity!r}: {reply}")
    level = level_of(target, line)
    hold(level["received"] == 5 and level["available"] == 5, f"the stock changed: {level}")


@attack("T5", "/shop/cart")
def tampered_cart(target):
    """A buyer sends a variant and a quantity, and nothing else counts"""
    a = target.a
    variant = a.variants()[0]
    path = f"/shop/cart/lines/{variant['id']}"
    for extra in ("unit", "price", "total", "discount", "tax", "unit_price"):
        reply = a.call("PUT", path, body={"quantity": 1, extra: {"amount": 1, "currency": "INR"}}, idempotency=False)
        hold(reply.refused, f"the field `{extra}` was accepted")
    for quantity in MADE_UP_AMOUNTS[1:]:
        reply = a.call("PUT", path, body={"quantity": quantity}, idempotency=False)
        hold(reply.refused, f"quantity {quantity!r}: {reply}")
    cart, _ = a.cart(variant, 2)
    line = cart["quote"]["lines"][0]
    hold(total_of(line["unit"]) == total_of(variant["unit"]), f"the price is {line['unit']}, not {variant['unit']}")
    other = target.b.variants()[0]
    reply = a.call("PUT", f"/shop/cart/lines/{other['id']}", body={"quantity": 1}, idempotency=False)
    hold(reply.refused or not reply.json["lines"], "shop B's product went into shop A's cart")


@attack("T5", "/shop/checkout")
def tampered_checkout(target):
    """A buyer who names another total does not get an order, and the total adds up"""
    a = target.a
    variant = a.variants()[0]
    cart, cookie = a.cart(variant, 3)
    right = cart["quote"]["total"]
    for wrong in ({**right, "amount": right["amount"] - 1}, {**right, "amount": 0}, {**right, "amount": 1},
                  {**right, "amount": -right["amount"]}, {**right, "currency": "JPY"}):
        reply = a.checkout(cart, cookie, total=wrong)
        hold(reply.refused, f"{wrong} was accepted instead of {right}")
    for field in ("total", "discount", "state", "payment_state", "organisation_id", "customer_id", "price_list_id"):
        reply = a.checkout(cart, cookie, **{field: "paid"})
        hold(reply.refused, f"the field `{field}` was accepted")
    # Paying on account is for organisations.
    hold(a.checkout(cart, cookie, payment_method="credit").refused, "a stranger bought on credit")
    placed = a.checkout(cart, cookie)
    hold(placed.ok, f"an honest checkout failed: {placed}")
    order = placed.json["order"]
    hold(total_of(order["total"]) == total_of(right), "the order has another total than the cart")
    hold(sum(step["amount"]["amount"] for step in order["steps"]) == order["total"]["amount"],
         "the steps do not add up to the total")
    hold(order["total"]["amount"] >= 3 * variant["unit"]["amount"], "the order costs less than its goods")


@attack("T4", "/shop/checkout")
def double_checkout(target):
    """Eight clicks on `Place order` make one order"""
    a = target.a
    cart, cookie = a.cart(a.variants()[0])
    same = {"email": "impatient@example.test"}
    # A new key each time: the cart itself must allow only one order.
    replies = together([lambda: a.checkout(cart, cookie, **same)] * 8)
    numbers = {r.json["order"]["number"] for r in replies if r.ok}
    hold(len(numbers) == 1, f"one cart became {len(numbers)} orders: {[str(r) for r in replies]}")
    hold(all(r.ok or r.refused or r.status == 503 for r in replies), [str(r) for r in replies])


@attack("T3", "/shop/checkout")
def coupon_race(target):
    """A coupon for one use, sent by ten buyers at the same moment, is used once"""
    a, coupon = target.a, target.a.need("coupon")
    carts = [a.cart(a.variants()[0], coupon=coupon["code"]) for _ in range(10)]
    replies = together([lambda c=cart, k=cookie: a.checkout(c, k) for cart, cookie in carts])
    used = sum(r.ok and r.json["order"]["discount"]["amount"] != 0 for r in replies)
    hold(used <= coupon["max_uses"], f"the coupon was used {used} times")
    hold(used, f"nobody could use the coupon: {replies[0]}")


@attack("T3", "/shop/checkout")
def flash_sale(target):
    """More buyers than units of one product check out at once, and none is oversold"""
    a, scarce = target.a, target.a.need("scarce_variant")
    buyers = scarce["available"] + 15
    carts = [a.cart(scarce) for _ in range(buyers)]
    replies = together([lambda c=cart, k=cookie: a.checkout(c, k) for cart, cookie in carts])
    sold = sum(r.ok for r in replies)
    hold(sold <= scarce["available"], f"{sold} orders for {scarce['available']} units")
    hold(all(r.ok or r.refused or r.status == 503 for r in replies), {r.status for r in replies})
    hold(sold == scarce["available"] or any(r.status == 503 for r in replies), f"only {sold} units were sold")


@attack("T5 T16", "/v1/orders")
def greedy_refund(target):
    """No refund is negative, in another currency or more than was paid"""
    a = target.a
    placed = a.checkout(*a.cart(a.variants()[0]))
    hold(placed.ok, placed)
    order = placed.json["order"]
    path, cookie = f"/v1/orders/{order['id']}", target.staff()
    a.call("POST", f"{path}/payment-received", cookie=cookie)
    total = order["total"]["amount"]
    for amount, currency in ((total + 1, "INR"), (-1, "INR"), (0, "INR"), (total, "USD"), (2**63 - 1, "INR")):
        reply = a.call("POST", f"{path}/refunds", cookie=cookie, body={
            "amount": {"amount": amount, "currency": currency}, "reason": "test", "restock": False})
        hold(reply.refused, f"a refund of {amount} {currency} for an order of {total}: {reply}")
    body = {"amount": order["total"], "reason": "test", "restock": False}
    replies = together([lambda: a.call("POST", f"{path}/refunds", cookie=cookie, body=body)] * 6)
    hold(sum(r.ok for r in replies) <= 1, "the same order was refunded twice")
    refunded = a.api("GET", path).json["refunded"]["amount"]
    hold(refunded <= total, f"{refunded} was refunded of {total}")


@attack("T1 T6", "/shop/payments")
def made_up_claims(target):
    """A browser that says it has paid, or comes from the host, is not believed without a signature"""
    a = target.a
    pending, secret = a.need("razorpay.pending_order"), a.need("razorpay.webhook_secret")
    payment = "pay_" + uuid.uuid4().hex[:14]
    right = f"{pending['gateway_order_id']}|{payment}".encode()
    # The secret of the messages is not the secret of the shop's account.
    for signature in ("", "x", "0" * 64, hashlib.sha256(right).hexdigest(), sign(right, ""), sign(right, secret)):
        reply = a.call("POST", f"/shop/payments/{pending['payment_id']}/razorpay", idempotency=False,
                       body={"gateway_payment_id": payment, "signature": signature})
        hold(reply.refused, f"the signature `{signature[:12]}` was taken: {reply}")
    hold(state_of(target) != "paid", "a made-up claim paid the order")
    for token in ("", "x", "a.b.c", "0" * 64, a.need("api_key"), pending["token"]):
        reply = a.call("POST", "/shop/session/host", body={"token": token, "code": None}, idempotency=False)
        hold(reply.refused and not reply.cookie(), f"the token `{token[:6]}` signed somebody in: {reply}")


@attack("T6", "/hooks/razorpay")
def forged_payment(target):
    """A payment message counts only with the gateway's signature over exactly these bytes"""
    a, body = target.a, captured(target)
    secret = a.need("razorpay.webhook_secret")
    good = sign(body, secret)
    tries = {
        "no signature": (body, None),
        "an empty signature": (body, ""),
        "a made-up signature": (body, "0" * 64),
        "another secret": (body, sign(body, "guess")),
        "an empty secret": (body, sign(body, "")),
        "changed bytes": (body.replace(b"captured", b"captureD", 1), good),
        "an added space": (body + b" ", good),
        "a bare hash": (body, hashlib.sha256(body).hexdigest()),
    }
    for name, (sent, signature) in tries.items():
        reply = pay(target, sent, signature)
        hold(reply.status in (400, 401, 403), f"{name}: {reply}")
    crossed = target.b.call("POST", f"/hooks/razorpay/{target.b.id}", body=body, idempotency=False,
                            headers={"X-Razorpay-Signature": good, "X-Razorpay-Event-Id": str(uuid.uuid4())})
    hold(crossed.refused, "shop A's signature works at shop B")
    hold(state_of(target) != "paid", "a forged message paid the order")


@attack("T6", "/hooks/razorpay")
def wrong_and_repeated_payment(target):
    """A signed payment of another amount pays nothing, and a repeated one counts once"""
    pending = target.a.need("razorpay.pending_order")
    secret = target.a.need("razorpay.webhook_secret")
    for change in ({"amount": 100}, {"currency": "USD"}, {"order_id": "order_unknown"}, {"status": "failed"}):
        body = captured(target, **change)
        reply = pay(target, body, sign(body, secret))
        hold(reply.status in (200, 204, 400), f"{change}: {reply}")
        hold(state_of(target) != "paid", f"a payment with {change} paid the order")
    # Lynerrum takes a message for three days: the gateway repeats one for a day. Exactly
    # three days is still inside, so this is a little more.
    old = captured(target, at=int(time.time()) - 3 * 86_400 - 60)
    pay(target, old, sign(old, secret))
    hold(state_of(target) != "paid", "a message more than three days old paid the order")
    body, event = captured(target), str(uuid.uuid4())
    replies = together([lambda: pay(target, body, sign(body, secret), event)] * 6)
    hold(any(r.ok for r in replies), f"the honest message was refused: {replies[0]}")
    hold(state_of(target) == "paid", "the honest message did not pay the order")
    pay(target, body, sign(body, secret), event)
    order = read_pending(target)
    hold(order["refunded"]["amount"] == 0, "a repeated message was taken for a second payment")
    hold(total_of(order["total"]) == total_of(pending["amount"]), "the total changed")


@attack("T5", "/shop/test-payments")
def made_up_test_payment(target):
    """The test gateway does not confirm payments that do not exist"""
    for outcome in ("paid", "refunded", "", None):
        reply = target.a.call("POST", f"/shop/test-payments/{uuid.uuid4()}", body={"outcome": outcome})
        hold(reply.refused, reply)


def new_stock(target, quantity):
    line = {"variant_id": str(uuid.uuid4()), "location_id": str(uuid.uuid4())}
    reply = target.a.api("POST", "/v1/stock/receipts", {**line, "quantity": quantity})
    hold(reply.ok, f"stock could not be received: {reply}")
    return line


def level_of(target, line):
    return target.a.api("GET", f"/v1/stock/levels/{line['variant_id']}/{line['location_id']}").json


def captured(target, at=None, **change):
    """What Razorpay sends when it has taken the money."""
    pending = target.a.need("razorpay.pending_order")
    at = at or int(time.time())
    payment = {
        "id": "pay_" + uuid.uuid4().hex[:14], "entity": "payment", "amount": pending["amount"]["amount"],
        "currency": pending["amount"]["currency"], "status": "captured", "order_id": pending["gateway_order_id"],
        "method": "upi", "captured": True, "created_at": at, **change}
    return json.dumps({
        "entity": "event", "account_id": "acc_example", "event": "payment.captured", "contains": ["payment"],
        "payload": {"payment": {"entity": payment}}, "created_at": at}).encode()


def sign(body, secret):
    return hmac.new(secret.encode(), body, hashlib.sha256).hexdigest()


def pay(target, body, signature, event=None):
    return target.a.call("POST", f"/hooks/razorpay/{target.a.id}", body=body, idempotency=False, headers={
        "X-Razorpay-Signature": signature, "X-Razorpay-Event-Id": event or str(uuid.uuid4())})


def read_pending(target):
    pending = target.a.need("razorpay.pending_order")
    reply = target.a.call("GET", f"/shop/orders/{pending['number']}?token={pending['token']}")
    hold(reply.ok, f"the order that waits for a payment cannot be read: {reply}")
    return reply.json


def state_of(target):
    return read_pending(target)["payment_state"]
