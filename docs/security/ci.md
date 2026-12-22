# What the workflows check

Which of the [twenty threats](threat-model.md) each workflow covers, and what none of them does. A green tick means that these checks passed. It does not mean that Lynerrum is safe.

## The workflows

| Workflow | When | What stops it |
|---|---|---|
| [`ci.yml`](../../.github/workflows/ci.yml) | Every change | A failing test, a module that names another's tables, a changed migration, a wrong licence, test support in the release program |
| [`security.yml`](../../.github/workflows/security.yml) | Every change, weekly | A known hole in a dependency, a secret in any commit, an unsafe workflow, a hole in the image. CodeQL findings appear under Security; it leaves out only [`crates/*/tests`](../../.github/codeql/config.yml), which hold invented passwords |
| [`dast.yml`](../../.github/workflows/dast.yml) | Every change, nightly | An attack on a running shop that works, or a backup that cannot be restored |
| [`performance.yml`](../../.github/workflows/performance.yml) | Pull requests, nightly | Anything oversold, a ledger that does not add up, a missed limit |
| [`scorecard.yml`](../../.github/workflows/scorecard.yml) | `main`, weekly | Nothing: it reports how the project itself is run |
| [`release.yml`](../../.github/workflows/release.yml) | A tag `v*` | The owner, who must approve |

The rules for the workflows themselves: only the rights each job needs; every action pinned to a commit; no `pull_request_target`; nothing a stranger can write, such as a title, inside a script; no cache in a release; scanners never run in a job that may write. `zizmor` and `actionlint` check this.

## Threats

`attack` means a function in [`scripts/attack`](../../scripts/attack), which `dast.yml` runs against the real program. Until a part of Lynerrum exists its attacks report "not built yet", so read the job's summary and not only its colour.

| # | Threat | Covered by |
|---|---|---|
| T1 | Another tenant's data | Attacks `no_login`, `stock_of_another_shop`, `ids_of_another_shop`, `customer_elsewhere`, `receipts`, `host_header`, `undocumented_routes`. The database's own audit runs with each `lynerrum migrate`. `check-modules.sh` |
| T2 | Tenant setting on a reused connection | Rust tests in `ci.yml` |
| T3 | Races | Attacks `stock_race`, `coupon_race`, `flash_sale`. The benchmark and the load tests, followed by questions to the database |
| T4 | Retries | Attacks `repeated_request`, `reused_key`, `double_checkout`. Database: no order is paid twice |
| T5 | Changed price or quantity | Attacks `made_up_quantities`, `tampered_cart`, `tampered_checkout`, `greedy_refund`, `made_up_test_payment` |
| T6 | Payment messages | Attacks `forged_payment`, `wrong_and_repeated_payment` |
| T7 | Hostile input | Attacks `oversized_body`, `two_lengths`, `strange_json`, `strange_addresses`, `talkative_errors`. Schemathesis, ZAP |
| T8 | Script on the payment page | Attack `headers_of_pages`. ZAP |
| T9 | Stored script | Attacks `stored_script`, `headers_of_the_api`. CodeQL |
| T10 | Hostile page around an element | Attacks `embed_token`, `open_cors` |
| T11 | Framed panel | Attack `headers_of_pages`, for `frame-ancestors` only |
| T12 | Webhook aimed inside | Attack `inside_address`. It does not cover a name that changes its address between the check and the use: that needs a Rust test |
| T13 | Extensions | Not covered here. Rust tests of the module |
| T14 | Bots that hold all stock | **Not covered.** The contract does not say what the limit is |
| T15 | Account takeover | Attacks `guessed_password`, `guessed_code`, `who_has_an_account`, `who_is_a_customer`, `cookie_flags`, `planted_cookie`, `cross_site`, `signed_out`, `bad_credentials`, `made_up_invitation` |
| T16 | Abuse by staff | Attacks `weak_key`, `greedy_refund`, `secrets_in_the_log`. That a refund needs a fresh sign-in is not covered here |
| T17 | Operator reads tenant data | Attack `staff_at_the_console`, which also refuses console routes to orders, customers and products |
| T18 | Spreadsheet formula | Attack `spreadsheet_formula` |
| T19 | Malicious dependency | `cargo deny`, `cargo audit`, `npm audit` with signatures, dependency review, Trivy, no install scripts, a week's wait in Dependabot, signed provenance and a list of materials with each release |
| T20 | Fake discounts | **Not covered here.** Rust tests of the pricing module |

## How we know that an attack would notice

[`test_attack.py`](../../scripts/attack/test_attack.py) runs the suite against a pretend shop, first with all defences and then with one missing at a time. Each missing defence must be caught by its attack. It runs in `ci.yml`.

## Choices

- **Tools come by checksum, not by action.** [`tool.sh`](../../scripts/ci/tool.sh) downloads fixed versions and compares them with checksums kept here. Tags of actions have been moved to stolen versions before. The price: Dependabot does not raise these versions, nor the two scanner images in [`scan.sh`](../../scripts/ci/scan.sh). Look at both every three months.
- **No Semgrep.** It works without an account, but fetches its rules at run time, unpinned. CodeQL covers the same ground.
- **ZAP warnings do not stop a build**, except the rules in [`rules.tsv`](../../.github/zap/rules.tsv). Read its report before a release.

## To repeat it on your own machine

On Linux with Podman, `jq`, `psql` and Python 3:

```sh
cargo build --release --locked -p lynerrum
scripts/with-lynerrum.sh python3 scripts/attack/run.py
scripts/with-lynerrum.sh perf/run.sh
scripts/with-lynerrum.sh scripts/restore-drill.sh
```
