# SPDX-License-Identifier: AGPL-3.0-only
"""Guessing passwords and codes. These run last: a good defence may shut us out."""

import statistics
import time
import uuid

from client import somebody
from suite import attack, hold


def sign_in(target, email, password, address=None):
    return target.a.call("POST", "/v1/session", body={"email": email, "password": password}, idempotency=False,
                         address=address, patient=False)


@attack("T15", "/v1/session")
def who_has_an_account(target):
    """A wrong password and an unknown address get the same answer in the same time"""
    known = target.a.need("staff")[-1]["email"]

    def measure(email):
        start = time.perf_counter()
        reply = sign_in(target, email() if callable(email) else email, "Wrong-" + uuid.uuid4().hex)
        return reply, time.perf_counter() - start

    pairs = [(measure(known), measure(lambda: f"{uuid.uuid4().hex}@example.test")) for _ in range(4)]
    for (one, _), (other, _) in pairs:
        hold(one.refused and other.refused, f"{one}, {other}")
        same = one.status == other.status and one.code == other.code and one.json.get("detail") == other.json.get("detail")
        hold(same or 429 in (one.status, other.status), f"the answers differ: {one}, {other}")
    timed = [(a, b) for (one, a), (other, b) in pairs if 429 not in (one.status, other.status)]
    if timed:
        with_account, without = (statistics.median(times) for times in zip(*timed))
        hold(max(with_account, without) < 0.03 or 0.4 < with_account / without < 2.5,
             f"{with_account * 1000:.0f} ms with an account, {without * 1000:.0f} ms without")


@attack("T15", "/shop/session")
def who_is_a_customer(target):
    """Asking for a sign-in code does not tell who is a customer"""
    known = target.a.need("customers")[0]["email"]
    replies = [target.a.call("POST", "/shop/session/code", body={"email": email}, idempotency=False)
               for email in (known, f"{uuid.uuid4().hex}@example.test")]
    hold(replies[0].status == replies[1].status == 204, [str(r) for r in replies])


@attack("T15", "/shop/session")
def guessed_code(target):
    """After forty wrong guesses even the right sign-in code is worthless"""

    def enter(email, code):
        return target.a.call("POST", "/shop/session", body={"email": email, "code": code}, idempotency=False, patient=False)

    honest, victim = (f"{uuid.uuid4().hex}@example.test" for _ in range(2))
    for email in (honest, victim):
        reply = target.a.call("POST", "/shop/session/code", body={"email": email}, idempotency=False)
        hold(reply.ok, f"no code was sent: {reply}")
    # A code that nobody guessed at must work, or the refusal below would prove nothing.
    reply = enter(honest, target.code_for(honest))
    hold(reply.ok, f"an untouched code does not work: {reply}")
    right = target.code_for(victim)
    for guess in range(40):
        reply = enter(victim, f"{(int(right) + 1 + guess) % 1_000_000:06}")
        hold(reply.refused, f"a wrong code was accepted: {reply}")
    reply = enter(victim, right)
    hold(reply.refused, "the code still works after forty wrong guesses")
    return f"the right code was then refused with {reply.status}"


@attack("T15", "/v1/session")
def guessed_password(target):
    """Password guessing is stopped, for one account and for many accounts from one address"""
    notes = []
    known, mine = target.a.need("staff")[-1]["email"], somebody()
    ways = {
        "one account, from many addresses": (lambda: known, somebody),
        # The proxy adds the true address at the end. What stands before it is a lie.
        "many accounts, from one address that lies": (lambda: f"{uuid.uuid4().hex}@example.test", lambda: f"{somebody()}, {mine}"),
    }
    for name, (email, address) in ways.items():
        for guess in range(60):
            reply = sign_in(target, email(), f"Password-{guess}", address())
            hold(reply.refused, reply)
            if reply.status == 429:
                hold(reply.header("retry-after"), "429 without Retry-After")
                notes.append(f"{name}: after {guess + 1}")
                break
        else:
            hold(False, f"sixty passwords for {name} were allowed")
    return ", ".join(notes)
