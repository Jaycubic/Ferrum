# Threat model

Status: proposed, 2026-12-21. Reviewed whenever a feature changes what can be attacked. The tests that prove the controls are listed [below](#tests-of-tenancy-stock-and-retries).

## Assets

1. Separation between tenants.
2. Money: prices, orders, refunds, credit limits, supplier balances.
3. Personal data: names, addresses, phone numbers, order history.
4. Secrets: gateway keys, webhook secrets, signing keys, API keys.
5. Stock truth: goods must not be sold twice or held hostage.

## Trust boundaries

Shopper browser, host page around an element, staff browser, API client, gateway webhook, uploaded file or CSV, tenant theme and content, tenant extension, outgoing webhook address, and the platform operator.

## Threats and controls

| # | Attack | Control |
|---|---|---|
| T1 | Read another tenant by changing an id | Tenant from credentials only; `TenantTx`; forced row security; tenant in every key. A new table with a `tenant_id` but no policy fails CI |
| T2 | Tenant setting leaks through a pooled connection | Transaction-local setting; no rows without a tenant |
| T3 | Concurrent requests spend a coupon twice or oversell (ACIDRain) | Conditional updates, unique keys, one row per unit of stock |
| T4 | Retry charges twice | Idempotency keys stored with the result |
| T5 | Change the price in the request | Server recomputes; the client can send only variant and quantity |
| T6 | Forged or replayed payment webhook | Signature on raw bytes, time window, event id used once, amount and currency compared with the order |
| T7 | Nested input builds unexpected objects (SessionReaper) | Closed request types, unknown fields refused, depth and size limits, no polymorphic decoding |
| T8 | Script theft on the payment page | Hosted fields, strict content policy, no tenant scripts on checkout, separate origin |
| T9 | Stored script in product text, theme or SVG | Structured content instead of HTML, typed theme values, images re-encoded on a separate origin |
| T10 | Hostile host page around an element | Token limited to origin and scopes; no private data in elements |
| T11 | Panel framed by another site | `frame-ancestors` from the tenant's allowlist; origin checked on every message |
| T12 | Webhook URL aimed at internal systems | HTTPS only, all resolved addresses checked and pinned, no redirects |
| T13 | Extension steals data or loops forever | WebAssembly without network or files; instruction, memory and time limits; output checked |
| T14 | Bot holds all stock | Short holds, limits per buyer and address, holds only once payment starts |
| T15 | Account takeover | Authenticator codes offered to staff; one-time codes for customers; limits by account and address; no user enumeration |
| T16 | Staff abuse or stolen session: refunds, exports | Narrow permissions, fresh sign-in for refunds and exports, journal |
| T17 | Operator reads tenant data | The console has no route to tenant records, and its database role cannot read them |
| T18 | Spreadsheet formula in an export | Cells beginning with `=`, `+`, `-`, `@` are escaped |
| T19 | Malicious dependency | Lockfile, `cargo deny`, `cargo audit`, pinned actions, install scripts blocked, signed releases with an SBOM |
| T20 | Fake discount or dark pattern by the shop itself | "Was" price computed from history; urgency and scarcity need evidence; sponsored label cannot be hidden |

## Tests of tenancy, stock and retries

| # | Tests |
|---|---|
| T1 | [`isolation.rs`](../../crates/lynerrum-db/tests/isolation.rs): `a_tenant_sees_only_its_rows`, `a_tenant_cannot_change_another_tenants_rows`, `writing_for_another_tenant_is_refused`, `the_app_cannot_read_the_directory`, `server_refuses_owner_and_superuser`, `scope_cannot_be_forged`, `shipped_schema_passes_the_audit`, `audit_catches_a_bad_table`. [`escrow.rs`](../../crates/lynerrum-stock/tests/escrow.rs): `another_tenants_hold_is_unknown`. [`api.rs`](../../crates/lynerrum-http/tests/api.rs): `other_tenants_hold_gets_404`, `missing_and_bad_keys_get_401`, `missing_permission_gets_403` |
| T2 | `isolation.rs`: `no_tenant_means_no_rows`, `a_reused_connection_forgets_the_tenant` |
| T3, stock only | [`races.rs`](../../crates/lynerrum-stock/tests/races.rs): `two_hundred_buyers_hundred_units`, `mixed_quantities_do_not_deadlock`, `opposite_carts_do_not_deadlock`, `a_unit_freed_while_waiting_is_found`, `claim_and_expiry_have_one_winner`, `busy_last_unit_is_not_empty`, `any_sequence_agrees_with_a_simple_model` |
| T4, stock only | [`idempotency.rs`](../../crates/lynerrum-db/tests/idempotency.rs): `second_call_replays_the_first_answer`, `same_key_other_body_is_a_mismatch`, `rollback_forgets_the_key`, `simultaneous_duplicates_run_once`. `api.rs`: `replay_returns_the_same_hold`, `same_key_other_body_gets_409` |
| T7 | `api.rs`: `unknown_field_gets_422`, `oversized_body_gets_413`, `deeply_nested_json_gets_4xx`, `impossible_quantities_and_carts_get_422` |
| T19 | [CI](../../.github/workflows/ci.yml): `cargo deny check` for advisories, licences and sources; `--locked` builds; actions pinned by commit. Signed releases and an SBOM come with the first release |

## Tests for the catalogue and prices

| # | Tests |
|---|---|
| T1 | [`catalog.rs`](../../crates/lynerrum-catalog/tests/catalog.rs): `another_tenants_catalogue_is_invisible`, `the_search_function_keeps_tenants_apart`, `the_search_role_reads_one_table_and_nobody_can_become_it`. [`pricing.rs`](../../crates/lynerrum-pricing/tests/pricing.rs): `another_tenants_prices_are_invisible`. Routes, in [`catalog.rs`](../../crates/lynerrum-http/tests/catalog.rs) and [`pricing.rs`](../../crates/lynerrum-http/tests/pricing.rs) of `lynerrum-http`: `another_tenants_catalogue_gets_404`, `another_tenants_prices_get_404`, `every_catalogue_route_needs_a_key_and_its_permission`, `every_price_route_needs_a_key_and_its_permission` |
| T3, coupons | `lynerrum-pricing`, `pricing.rs`: `a_hundred_buyers_and_ten_coupons`, `one_order_at_once_counts_once`. `lynerrum-catalog`, `catalog.rs`: `opposite_moves_at_once_make_no_circle`, `simultaneous_products_cannot_share_a_sku` |
| T5 | `lynerrum-http`, `pricing.rs`: `a_caller_cannot_send_a_price`, `a_quote_is_right_and_its_signature_can_be_checked`. [`quote.rs`](../../crates/lynerrum-pricing/tests/quote.rs): properties of every total, and `the_published_test_vector_is_right` |
| T9 | `lynerrum-http`, `catalog.rs`: `scripts_do_not_get_into_product_text_or_media`. [`media.rs`](../../crates/lynerrum-catalog/tests/media.rs): `pictures_are_drawn_anew_in_several_widths`, `other_files_are_refused`, `a_picture_bomb_is_refused_before_it_is_unpacked` |
| T20 | `lynerrum-http`, `pricing.rs`: `staff_cannot_type_a_was_price_or_edit_history`. `lynerrum-pricing`, `pricing.rs`: `nobody_can_write_change_or_delete_price_history`, `the_lowest_price_comes_from_history`, `after_a_promotion_there_is_no_honest_lowest_price` |

Search is the one place where row security is set aside: it would stop the database from using the search indexes. One function, owned by a role that can only read the search table and cannot log in, takes the tenant from the transaction and never from an argument.

Guessing coupon codes is limited for each address: 20 at once in a cart, then one every 6 seconds (`edge.rs`: `guessing_is_limited_where_it_pays`). Quotes, which can carry a code too, have their own limit of 60 and then one a second.

## Tests that prove shop pages, embedding and extensions

Settings tests are in [`storefront.rs`](../../crates/lynerrum-storefront/tests/storefront.rs), page and token tests in [`lynerrum-http/tests/storefront.rs`](../../crates/lynerrum-http/tests/storefront.rs), sandbox tests in [`sandbox.rs`](../../crates/lynerrum-extensions/src/sandbox.rs) and [`extensions.rs`](../../crates/lynerrum-extensions/tests/extensions.rs).

| # | Tests |
|---|---|
| T1 | `tenants_have_their_own_shop`, `each_shop_shows_its_own_settings`, `settings_routes_refuse_strangers_and_weak_keys`, `another_tenants_extension_is_unknown_and_never_runs`, `another_shops_extension_is_unknown`, `extension_routes_refuse_strangers_and_weak_keys`, `an_embed_token_is_good_for_one_tenant_and_a_short_time` |
| T8 | `only_pages_that_take_payment_may_load_the_provider`, `store_pages_carry_title_data_and_a_strict_policy`. No page allows inline scripts. Checkout and Trade have their own policy, not their own origin |
| Mails that lead away | Only staff with `settings:write` and a fresh sign-in can set the address in mails about orders, and the change is in the journal: `a_public_address_is_a_plain_https_address`, `links_in_mails_lead_to_the_shops_public_address` |
| T9, theme and pages | `only_colours_are_accents`, `unknown_fields_and_markup_types_are_refused`, `bad_settings_are_refused`, `links_cannot_run_or_leave_unnoticed`, `hostile_text_never_becomes_a_tag`, `any_text_keeps_the_page_whole`, `a_hostile_product_title_adds_no_element`, `every_accent_can_be_read_in_both_modes` |
| T10 | `an_embed_token_works_for_its_origin_shop_and_scope_only`, `other_sites_can_ask_only_for_embeddable_routes`, `a_token_opens_only_the_routes_of_its_scopes`, `only_the_cart_cookie_passes_in_either_direction`, `a_changed_embed_token_is_refused` |
| T11 | `panels_are_framed_only_by_listed_sites`, `origins_are_exact`, `staff_pages_come_from_their_own_entry`. The page's own check of each message is [described](../embedding.md) and belongs to the web interface |
| T13 | `an_endless_loop_is_stopped`, `a_loop_that_costs_little_fuel_is_stopped_too`, `memory_stops_growing_at_the_limit`, `deep_recursion_is_stopped`, `giant_and_misplaced_output_is_refused`, `imports_are_refused`, `code_that_runs_on_start_is_refused`, `bad_answers_propose_nothing_and_are_recorded`, `several_extensions_never_take_more_than_the_line_costs`, `an_extension_sees_the_cart_and_no_person`, `a_failed_check_refuses_the_order_unless_the_tenant_allows_it`. One shop cannot use up what all share: `a_shop_with_endless_rules_stops_no_other_shop`, `a_shop_has_one_turn_until_its_code_has_stopped`, `a_busy_shop_is_told_so_and_another_shop_is_not`, `trials_and_uploads_are_limited`, `a_plan_without_extensions_takes_no_new_ones` |
| T20, home page | `claims_without_evidence_cannot_be_stored`, `claims_without_evidence_are_found`. A word list catches usual wordings in English and Hindi. It cannot catch every wording, nor text in a picture |

## Tests that prove sign-in and the edge

[`identity.rs`](../../crates/lynerrum-http/tests/identity.rs) unless another file is named.

| # | Tests |
|---|---|
| T1, completed | `isolation.rs`: `audit_reads_what_a_policy_says`, `audit_reports_a_table_that_names_no_tenant`, `audit_reports_views_and_functions_with_their_owners_rights`, `audit_reports_a_role_that_can_reach_the_directory`, `a_key_is_useless_at_another_shops_address`, `a_shop_manages_its_own_keys_only`. `a_key_or_session_of_one_shop_is_useless_at_another`, `ids_of_another_shop_are_unknown`, `every_staff_route_checks_who_calls_and_what_they_may_do` |
| T15, no enumeration | `unknown_address_and_wrong_password_look_the_same`, `asking_for_a_code_says_nothing_about_the_address` |
| T15, brute force | `guessing_a_password_is_stopped`, `guessing_a_code_is_stopped_after_five`, `authenticator_and_recovery_codes_work_once`, `a_code_signs_in_once_and_not_after_ten_minutes`. [`edge.rs`](../../crates/lynerrum-http/tests/edge.rs): `a_forged_address_does_not_escape_the_limit`, `visitors_behind_a_trusted_proxy_are_counted_apart`. `password.rs`: `weak_passwords_are_refused`, `hashing_never_uses_more_than_its_share_of_cores` |
| T15, invitations | `an_invitation_works_once_and_only_at_its_shop` |
| T16, sessions | `signing_in_never_keeps_the_browsers_old_session`, `new_permissions_and_passwords_sign_out_everywhere`, `serious_changes_need_a_fresh_sign_in`, `idle_and_old_sessions_end` |
| T16, permissions | `nobody_deals_in_permissions_they_lack`, `two_managers_cannot_remove_each_other` |
| T16, users of a host | `a_hosts_user_signs_in_with_a_token_once`, `staff_cannot_make_a_host_token`, `a_host_token_used_twice_at_once_works_once`, `foreign_old_and_changed_host_tokens_are_refused`, `a_host_cannot_open_an_account_by_its_address`, `the_owner_of_an_address_takes_the_account_from_a_hosts_user`. [`orders.rs`](../../crates/lynerrum-http/tests/orders.rs): `a_claimed_address_brings_no_orders`, and in `orders/trade.rs` `a_claimed_address_opens_no_business`, `a_claimed_address_cannot_apply` |
| Cross-site requests | `requests_from_other_websites_are_refused`, `answers_tell_browsers_to_be_careful` |
| Stolen database | `a_stolen_database_names_nobody_and_opens_nothing` |
| Slow or greedy visitors | `edge.rs`: `a_visitor_who_never_finishes_the_headers_is_cut_off`, `one_address_cannot_take_every_connection` |
| Signing out | `anybody_can_always_sign_out`; for operators, in [`console.rs`](../../crates/lynerrum-http/tests/console.rs), `an_operator_can_always_sign_out` |
| Privacy | `export_shows_everything_and_erasure_leaves_nothing`, `a_customer_keeps_a_profile_and_addresses` |

Limits:

- Rate limits live in the memory of one process. A restart forgets them, and two processes allow twice as much.
- Somebody who knows a member of staff's address can use up that account's ten tries, and so keep its owner from signing in while the attack lasts.
- An authenticator is offered to staff, not demanded. Passkeys are not built.
- That unknown addresses take as long as known ones is built in, by doing the same work, but no test measures it.
- Lynerrum has no TLS of its own. It listens only on the local machine unless told otherwise, and needs a proxy in front.

## Sign-in with Google

The authorization code flow with PKCE (S256), run by the server. The browser never holds a token of Google's, and Lynerrum keeps none: it reads the ID token once. The code is in [`google.rs`](../../crates/lynerrum-identity/src/google.rs), the tests are in [`lynerrum-http/tests/google.rs`](../../crates/lynerrum-http/tests/google.rs) and run against a stand-in that signs real tokens.

| Attack | Control | Tests |
|---|---|---|
| Forged or borrowed ID token | RS256 only, whatever the token says; key by `kid` from Google's list; `iss`, `aud`, `azp`, `exp`, `iat` and `nonce` checked; `email_verified` must be true | `a_token_that_is_wrong_in_any_way_signs_nobody_in` |
| Somebody is made to finish a stranger's sign-in, or a `code` or `state` is stolen or used again | One row for each sign-in, bound to the shop, to the audience and to a cookie of this browser (`HttpOnly`, `Strict`, `__Host-`), for ten minutes. The first code that arrives uses it up | `a_sign_in_belongs_to_one_browser_one_shop_and_one_moment` |
| A customer's sign-in is used at the Desk | The audience is in the row, and each has its own cookie and address | `customers_and_staff_cannot_use_each_others_sign_in` |
| Takeover through an address that changed hands | Google's id for the person decides, not the address. For an id that is new here, the address counts by itself only if Google runs the mailbox (gmail.com, or a Workspace domain in `hd`). Any other address also needs a mailed code | `any_other_address_needs_a_mailed_code_the_first_time`, `guessing_the_mailed_code_is_stopped`, `an_address_that_changed_hands_takes_the_account_from_the_old_holder` |
| A stranger becomes staff, or learns who works here | Google never makes staff. All who may not enter get one answer. A person who has a Google account linked keeps that one, and a new invitation ends the link | `google_never_makes_staff_and_says_the_same_to_all_who_may_not` |
| Google used to get around the authenticator or the limits | Two-factor codes as after a password, and one count of tries for both ways | `an_authenticator_is_still_asked_for_and_guessing_is_stopped` |
| A stolen Google session is used for refunds or exports | The session is never fresh: these still ask for the password | `staff_sign_in_but_the_session_is_not_fresh` |
| Sent to another website | The return address comes from the settings or the shop's known hosts, never from an unchecked `Host`. `return_to` takes only a path | `nobody_is_sent_to_another_website`, `a_website_in_front_of_the_shop_gets_its_customers_back` |
| Many invented key ids make the server call Google | One call a minute at most for an unknown key, and one at a time | `googles_keys_are_kept_and_asked_for_again_with_care` |
| Secrets and personal data | The client secret is sealed and never shown. Google's id and the address are kept as keyed hashes, and what waits for a code is sealed | `the_setting_is_guarded_and_never_shows_its_secret`, `export_names_the_link_and_erasure_removes_it` |

Limits:

- Whoever controls a person's Google account controls their sign-in here. For staff, the authenticator and the password for serious changes stand in the way.
- The administrator of a Workspace domain can open any mailbox of it, and so any account with such an address. The same holds for mailed codes.
- Lynerrum does not hear when a Google account is closed. Sessions end by their own rules, and staff who leave must be deactivated.
- Google's key list is kept for an hour, and for a day while Google cannot be reached.

## Tests for payments, the journal and webhooks

| # | Tests |
|---|---|
| T1 | [`payments.rs`](../../crates/lynerrum-payments/tests/payments.rs): `every_table_hides_other_tenants`, `another_tenants_payment_is_unknown`, `only_a_tenant_with_a_gateway_has_a_hook`. [`ledger.rs`](../../crates/lynerrum-payments/tests/ledger.rs): `another_tenant_sees_no_entries`. [`journal.rs`](../../crates/lynerrum-journal/tests/journal.rs): `every_table_hides_other_tenants`. [`webhooks.rs`](../../crates/lynerrum-journal/tests/webhooks.rs): `another_tenants_webhook_is_unknown`. [`money.rs`](../../crates/lynerrum-http/tests/money.rs): `another_tenant_sees_nothing_of_this_one`, `every_staff_route_needs_a_login_and_its_permission` |
| T4, payments and refunds | `payments.rs`: `starting_twice_changes_nothing`, `parallel_attempts_for_one_order_leave_one_open`, `a_second_payment_for_a_paid_order_goes_back`, `a_second_charge_for_one_attempt_goes_back`, `a_refund_whose_answer_was_lost_is_paid_once`, `parallel_refunds_never_exceed_the_payment`. `ledger.rs`: `parallel_entries_add_up_and_the_same_cause_counts_once` |
| T6 | `payments.rs`: `a_forged_message_does_nothing`, `a_repeated_message_acts_once`, `the_same_message_many_times_at_once_acts_once`, `a_message_outside_the_time_window_does_nothing`, `a_wrong_amount_or_currency_pays_nothing_and_is_noted`, `messages_in_the_wrong_order_end_in_the_same_state`, `unknown_and_strange_messages_are_harmless`, `a_browsers_claim_is_checked_with_the_gateway`. `money.rs`: `the_gateways_messages_need_a_signature` |
| T12 | [`address.rs`](../../crates/lynerrum-net/src/address.rs): `evil_addresses_are_not_public`. [`client.rs`](../../crates/lynerrum-net/tests/client.rs): `only_plain_https_addresses_are_taken`, `a_name_that_leads_inside_is_refused`, `a_redirect_is_not_followed`, `an_answer_is_read_up_to_the_limit`, `silence_ends_in_a_timeout`. `webhooks.rs`: `a_webhook_cannot_reach_inside` |
| T16, the journal only | `journal.rs`: `altering_the_database_is_found`, `no_role_can_change_the_journal`, `a_late_commit_is_sealed_later_and_leaves_no_gap`, `parallel_writers_and_sealers_make_one_sound_chain`. [`chain.rs`](../../crates/lynerrum-journal/src/chain.rs): `a_changed_event_is_found`, `a_removed_record_is_found`, `reordered_records_are_found`, `an_inserted_record_is_found`, `a_chain_made_with_another_key_is_found`. `payments.rs`: `a_refund_names_who_asked_for_it`. [`cli.rs`](../../crates/lynerrum/tests/cli.rs): `verify_finds_an_altered_journal` |
| Secrets and personal data | `payments.rs`: `secrets_are_sealed_and_a_method_must_be_switched_on`, `nothing_personal_from_a_message_is_kept`. `webhooks.rs`: `the_secret_is_sealed_and_shown_once`. `money.rs`: `payment_settings_never_show_a_secret`. [`event.rs`](../../crates/lynerrum-journal/src/event.rs): `personal_fields_are_refused`, `a_reference_cannot_carry_a_person` |

A journal whose newest seals were cut off still looks sound by itself. Only a hash kept somewhere else shows the loss, so keep the hash that `lynerrum verify` prints.

## Tests for carts, orders, returns and invoices

In `lynerrum-orders`: [`orders.rs`](../../crates/lynerrum-orders/tests/orders.rs), [`races.rs`](../../crates/lynerrum-orders/tests/races.rs) and [`property.rs`](../../crates/lynerrum-orders/tests/property.rs). Over HTTP, with a stand-in for the gateway: [`orders.rs`](../../crates/lynerrum-http/tests/orders.rs) of `lynerrum-http`, called "routes" here.

| # | Tests |
|---|---|
| T1 | `another_tenant_sees_nothing` (every table), `an_order_of_one_shop_cannot_use_another_shops_goods`. Routes: `another_shop_sees_and_changes_nothing`, `every_staff_route_needs_a_login_and_its_permission`, `an_order_opens_only_with_its_token_or_to_its_customer` |
| T3 | `races.rs`: `a_hundred_buyers_and_ten_units`, `a_coupon_is_not_used_too_often`, `carts_in_opposite_orders_never_block_each_other`, `only_one_of_cancel_and_dispatch_wins`, `payment_and_expiry_at_once_end_well`, `a_return_is_received_once`, `a_hundred_invoices_at_once_have_no_gap`. Routes: `a_double_click_places_one_order` |
| T4 | `one_payment_makes_one_sale`, `returns_restock_once_and_refund_once`, `refunds_stop_at_what_was_paid`, `money_that_comes_late_buys_the_goods_or_goes_back`. In [`refused.rs`](../../crates/lynerrum-orders/tests/refused.rs): `a_refused_refund_of_a_cancelled_order_can_be_tried_again`, `a_refused_refund_of_a_second_charge_can_be_tried_again`, `units_back_on_sale_are_not_sent_after_a_refused_refund`, `nothing_is_sent_or_refunded_after_the_bank_took_the_money`. Routes: `a_double_click_places_one_order`, `a_gateway_payment_from_checkout_to_refund` |
| T5 | `the_price_is_made_here_and_never_taken`. Routes: `a_price_from_the_browser_is_never_used` |
| T6, joined with orders | Routes: `a_gateway_payment_from_checkout_to_refund` |
| T7 | Routes: `a_price_from_the_browser_is_never_used` |
| Extensions cannot stop a shop | `races.rs`: `a_slow_extension_holds_up_nobody_else`, `old_answers_of_the_rules_do_not_count` |
| Secrets and personal data | `nothing_personal_is_written_in_the_open`, `staff_without_the_permission_see_no_person`, `an_erased_customer_leaves_only_tax_documents`. Routes: `an_embedded_cart_has_its_own_cookie`, `personal_data_needs_its_permission`, `staff_refund_only_after_a_fresh_sign_in`, `a_customer_is_erased_after_the_parcel_arrived` |
| Money and stock always agree | `property.rs`: `any_sequence_keeps_the_books_the_stock_and_the_money` |

## Privacy (DPDP)

- Every personal field is listed in a data register with purpose and retention before its table is merged.
- Contact fields are encrypted with a key per tenant. Lookups use a keyed hash.
- Export and erasure cover the database, search index, files and queued messages. Tax records that must be kept stay with contact details removed where the law permits.
- Personal data never enters logs, metrics or the journal.

## Rules for contributors

- `unsafe` is forbidden. `unwrap` and `panic!` are denied outside tests.
- Every new endpoint ships with a test that the wrong tenant, the wrong role and no login are each refused. The oldest stock routes test a missing login and the wrong tenant on one route each.
- Secrets come from files or the environment, and never appear in `Debug` output.

## Remaining risks

- Outgoing webhooks leave by the server's own network. A separate way out for them is not provided.
- One process holds all modules, so remote code execution would reach the whole cell. Mitigations: no `unsafe`, few dependencies, sandboxed extensions, one low-privilege system user. Large tenants can use their own cell.
- A malicious PostgreSQL superuser can bypass every database control. Journal seals exported off the server make tampering visible, not impossible.
- An independent penetration test is required before the first real payment.

### Tests that prove the console, tenant deletion and reviews

| Threat | Tests |
|---|---|
| T1 | [`separation.rs`](../../crates/lynerrum-tenancy/tests/separation.rs): `an_operators_role_can_read_no_table_of_a_tenant`, `the_server_and_the_worker_cannot_read_the_operators_tables`, `an_export_holds_one_shops_rows_and_can_be_taken_once`. [`reviews.rs`](../../crates/lynerrum-reviews/tests/reviews.rs): `another_shop_sees_and_changes_no_review`. [`reviews.rs`](../../crates/lynerrum-http/tests/reviews.rs) of `lynerrum-http`: `reviews_need_their_permission_and_their_own_shop` |
| T15 | `separation.rs`: `an_operator_needs_a_password_and_a_code_that_works_once`. [`console.rs`](../../crates/lynerrum-http/tests/console.rs): `operators_sign_in_with_a_password_and_a_code` |
| T16 | `console.rs`: `an_old_sign_in_cannot_close_a_shop`, `a_shop_takes_its_data_out_once_and_only_by_a_person`. `separation.rs`: `nobody_can_change_the_operators_trail` |
| T17 | `separation.rs`: `an_operators_role_can_read_no_table_of_a_tenant`, `the_console_refuses_a_role_that_could_read_shops`, `an_interrupted_creation_goes_on_with_the_same_shop`. `console.rs`: `the_console_does_not_exist_at_a_shops_host`, `health_shows_counts_and_no_person` |
| Limits of a plan | `separation.rs`: `a_limit_holds_under_parallel_requests`, `counted_limits_hold_after_the_next_count`. `console.rs`: `a_plan_limits_products_staff_and_requests`, `strangers_open_a_shop_only_where_that_is_switched_on` |
| Deletion that leaves something, or takes too much | [`demo.rs`](../../crates/lynerrum/tests/demo.rs): `deleting_a_shop_leaves_no_row_of_it_and_all_rows_of_others`, `price_history_goes_only_with_its_shop`, `a_guard_that_nobody_decided_about_stops_the_deletion_before_it_begins`. `separation.rs`: `a_shop_is_deleted_only_when_closed_and_after_its_time` |
| A shop takes a host that is not its own | `separation.rs`: `a_host_must_be_proved_and_belongs_to_one_shop`. `console.rs`: `a_host_needs_its_dns_record` |
| Bought or altered reviews | `reviews.rs`: `no_role_of_the_server_can_change_what_a_buyer_wrote`, `the_average_is_right_after_parallel_decisions`, `one_review_for_each_product_and_customer`; over HTTP `only_a_buyer_whose_order_arrived_can_review`, `a_published_review_shows_and_a_hidden_one_tells_its_writer_why` |

Not covered: an operator who also has the owner's connection or the master key can read everything. Keep those on the server and away from people's own machines.

## Tests for trade and reports

Trade tests are in [`lynerrum-trade/tests/trade.rs`](../../crates/lynerrum-trade/tests/trade.rs) and [`lynerrum-http/tests/orders/trade.rs`](../../crates/lynerrum-http/tests/orders/trade.rs), report tests in [`lynerrum-http/tests/orders/reports.rs`](../../crates/lynerrum-http/tests/orders/reports.rs).

| # | Tests |
|---|---|
| T1 | `another_tenant_sees_nothing`, `nobody_reaches_another_organisation`, `trade_routes_need_a_login_and_their_permission`, `another_shop_has_its_own_numbers` |
| T3, credit | `orders_at_once_never_pass_the_limit`, `approvals_at_once_never_pass_the_limit`, `admins_cannot_remove_each_other_at_once`, `a_suspension_counts_at_the_last_moment` |
| T4, credit | `credit_comes_back_exactly_once`, `only_orders_on_account_count`, `the_statement_agrees_with_the_ledger` |
| T5 | `prices_and_the_smallest_order_come_from_the_contract`, `a_price_that_rises_in_between_still_needs_approval`, `from_the_application_to_the_statement` |
| T16 | `approvals_need_somebody_else_with_the_right`, `only_an_admin_manages_the_members_and_one_always_stays`, `exports_need_a_fresh_sign_in_and_leave_a_trace` |
| T18 | `a_formula_stays_text`, `text_cannot_leave_its_cell`, `a_name_cannot_become_a_formula` |

Credit holds because everything that uses it, places an order or changes a contract locks the row of the organisation first, and what is used is always read from the ledger, never kept in a second place.

A transfer counts once: one on an order and one towards everything share one list of bank references for each organisation, in which spaces and small letters make no difference. A mistyped payment is never edited. It is undone by a second entry in the ledger, with a reason, after a fresh sign-in, and both stay on the statement: `a_transfer_counts_on_the_order_or_on_the_account`, `a_mistyped_payment_is_reversed_once_and_recorded_again`, `a_payment_is_taken_back_with_a_fresh_sign_in`. Not covered: staff who type two different references for one transfer. The statement shows both.

A supplier sees only orders with products that staff gave it, only its own lines, and the delivery address, without prices or the buyer's email address: `a_supplier_sends_only_its_own_goods`, `each_product_has_one_supplier_in_its_own_shop`. An address is gone from its list 30 days after the goods were sent. Who may see which orders is written to the journal.

An admin of an organisation has no order limit, because an admin could lift it. So no order can wait for an approval that nobody may give: `an_admin_has_no_limit_and_cannot_get_stuck`.
