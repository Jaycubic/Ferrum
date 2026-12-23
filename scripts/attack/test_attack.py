# SPDX-License-Identifier: AGPL-3.0-only
"""Shows that the attacks pass against a careful server and catch a careless one."""

import os
import unittest

import mock_shop
import run as suite
from suite import ATTACKS, Target

# A defence that is switched off, and the attacks that must notice.
CAUGHT_BY = {
    "console": "no_login",
    "invitation": "made_up_invitation",
    "tenant": "stock_of_another_shop",
    "ids": "ids_of_another_shop",
    "permission": "weak_key",
    "receipt": "receipts",
    "replay": "repeated_request",
    "oversell": "stock_race",
    "quantity": "made_up_quantities",
    "price": "tampered_cart",
    "total": "tampered_checkout",
    "double": "double_checkout",
    "coupon": "coupon_race",
    "flash": "flash_sale",
    "refund": "greedy_refund",
    "signature": "forged_payment",
    "claim": "made_up_claims",
    "amount": "wrong_and_repeated_payment",
    "old": "wrong_and_repeated_payment",
    "event": "wrong_and_repeated_payment",
    "big": "oversized_body",
    "script": "stored_script",
    "csv": "spreadsheet_formula",
    "ssrf": "inside_address",
    "csp": "headers_of_pages",
    "cookie": "cookie_flags",
    "planted": "planted_cookie",
    "csrf": "cross_site",
    "cors": "open_cors",
    "forwarded": "host_header",
    "invite": "host_header",
    "logout": "signed_out",
    "enumeration": "who_has_an_account",
    "guessing": "guessed_password",
    "code": "guessed_code",
}


class AttackSuite(unittest.TestCase):
    def attack(self, weak=(), only=None):
        server, shops = mock_shop.start(weak=weak)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.addCleanup(os.unlink, shops.mail)
        target = Target(f"http://127.0.0.1:{server.server_port}", shops.demo, mail=shops.mail)
        return {one.name: (outcome, note) for one, outcome, note in suite.run(target, only, lambda _: None)}

    def test_a_careful_server_passes(self):
        results = self.attack()
        self.assertEqual({}, {k: v for k, v in results.items() if v[0] == suite.FAILED})
        # Only the log is missing: a mock has none.
        self.assertEqual(["secrets_in_the_log"], [k for k, v in results.items() if v[0] == suite.NOT_BUILT])

    def test_each_missing_defence_is_caught(self):
        for weakness, name in CAUGHT_BY.items():
            with self.subTest(weakness):
                outcome, note = self.attack([weakness], [name])[name]
                self.assertEqual(suite.FAILED, outcome)
                # It must notice the weakness, not stumble over something else.
                self.assertNotRegex(note, r"^\w+(Error|Exception|Timeout): ")

    def test_an_empty_server_is_not_built_yet(self):
        server, shops = mock_shop.start()
        self.addCleanup(os.unlink, shops.mail)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        target = Target(f"http://127.0.0.1:{server.server_port}", {**shops.demo, "minimal": True})
        target.routes.all = [r for r in target.routes.all if r[1].startswith(("/health", "/v1/stock"))]
        results = {one.name: outcome for one, outcome, _ in suite.run(target, ["coupon_race", "stock_race"], lambda _: None)}
        self.assertEqual({"coupon_race": suite.NOT_BUILT, "stock_race": suite.PASSED}, results)

    def test_every_attack_is_told_apart(self):
        self.assertEqual(len(ATTACKS), len({one.name for one in ATTACKS}))
        self.assertLessEqual(set(CAUGHT_BY.values()), {one.name for one in ATTACKS})


if __name__ == "__main__":
    unittest.main()
