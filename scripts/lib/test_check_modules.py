# SPDX-License-Identifier: AGPL-3.0-only
import tempfile
import unittest
from pathlib import Path

from check_modules import check


class CheckModules(unittest.TestCase):
    def found(self, files):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "crates").mkdir()
            for name, text in files.items():
                path = root / "crates" / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
            return check(root)

    def test_own_schema_is_fine(self):
        self.assertEqual([], self.found({"lynerrum-stock/src/a.rs": 'q("SELECT 1 FROM stock.pool");'}))

    def test_another_modules_table_is_found_with_its_line(self):
        found = self.found({"lynerrum-orders/src/a.rs": 'fn f() {\n  q(\n    "SELECT 1\n     FROM stock.pool");\n}'})
        self.assertEqual(1, len(found))
        self.assertIn("a.rs:4: lynerrum-orders names `stock`", found[0])

    def test_raw_strings_joins_calls_and_quotes(self):
        for sql in (
            'r#"SELECT 1 FROM orders.a JOIN pricing.b ON true"#',
            '"SELECT pricing.lowest($1)"',
            'r#"DELETE FROM "pricing"."quote""#',
            '"update Pricing.quote set x = 1"',
            '"INSERT INTO pricing . quote VALUES (1)"',
        ):
            with self.subTest(sql):
                self.assertEqual(1, len(self.found({"lynerrum-orders/src/a.rs": f"q({sql});"})))

    def test_code_comments_and_names_of_events_are_not_sql(self):
        source = """
            // SELECT * FROM stock.pool
            /* UPDATE stock.pool */
            stock.reserve(); let quote = '"'; orders.from(stock.pool);
            const OP: &str = "stock.receive";
            tracing::info!("payments.paid"); const MAKE: &str = "catalog.create";
        """
        self.assertEqual([], self.found({"lynerrum-trade/src/a.rs": source}))

    def test_tests_and_the_benchmark_may_look_anywhere(self):
        sql = 'q("SELECT 1 FROM stock.pool");'
        self.assertEqual([], self.found({
            "lynerrum-orders/tests/a.rs": sql,
            "lynerrum-orders/src/b.rs": "#[cfg(test)]\nmod tests {\n" + sql + "}",
            "lynerrum-bench/src/main.rs": sql,
        }))

    def test_sql_files_are_read_whole(self):
        found = self.found({"lynerrum-http/src/a.sql": "-- journal.seal\nTABLE catalog.product;"})
        self.assertEqual(1, len(found))
        self.assertIn("a.sql:2", found[0])

    def test_the_foundation_is_shared(self):
        self.assertEqual([], self.found({"lynerrum-trade/src/a.rs": 'q("SELECT 1 FROM platform.setting");'}))


if __name__ == "__main__":
    unittest.main()
