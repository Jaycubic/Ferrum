# User research

Status: desk research only, 2026-12-21. **No Ferrum user has been interviewed.** The roles below are assumptions to test, not findings. Sources are in the [landscape research](../research/2026-12-21-landscape.md).

## Roles and jobs

| Role | Job | What gets in the way | What Ferrum tries | Evidence |
|---|---|---|---|---|
| **Shopper** | Buy the right thing without a bad surprise | Late costs, distrust, forced account | Full total on the product page, price reasons, guest checkout, delivery dates | Strong, US data |
| **Merchant owner** | Sell without breaking the law or being cheated | Discount rules, GST, returns | Compliance screen, price history, sealed journal | Assumed |
| **Merchant staff** | Clear today's work | Searching for what is stuck | Desk opens on work that needs action | Assumed |
| **Wholesale buyer** | Restock quickly at the agreed price | Phoning for price and stock, retyping orders | Contract price and live stock in one table, paste a list, repeat an order | Strong, US data |
| **Buyer's manager** | Control spending | Approvals by email | Limits and approvals inside the order | Moderate |
| **Supplier** | Know what to send and when payment comes | Unclear statements | Incoming orders, statements | Assumed |
| **Platform operator** | Run many shops without seeing their data | One shop slowing the rest | Cells, limits, consented support access | Assumed |
| **Host developer** | Add commerce to an app in days | Theming, sign-in, trust | Elements, panels, token exchange, verifiable quotes | Assumed |

## Design rules drawn from published studies

1. Show the full total, including delivery and tax, before checkout. Extra cost is the largest reason for abandoning (40%).
2. Never require an account to buy (18% leave). Offer one after payment.
3. Show a delivery date, not a speed.
4. Mark both required and optional fields. 32% of testers missed a required field when only optional ones were marked.
5. Show unit price when pack sizes differ. 67% of sites do not.
6. Always show active filters, and allow several values in one filter.
7. Let wholesale buyers see their own price and stock without asking (53% call or email).
8. Make repeating an order one action (36% retype it).

## Questions to answer with real people

1. When did you last decide not to buy something online? What happened just before?
2. What makes an Indian shopper choose cash on delivery over UPI for a new shop?
3. How does a wholesale buyer place a repeat order today, step by step?
4. What does a shop owner check first each morning, and where?
5. Do people open a price explanation, understand it, and trust the shop more afterwards?

Question 5 tests the main idea. **If the explanation does not raise trust or completion, keep the signed quote for integrations and make the panel smaller.**

## Plan

| Round | Method | People | Before |
|---|---|---|---|
| 1 | 45-minute interviews about the last real purchase, order or working day | 5 to 8 each: shoppers, shop owners or staff, wholesale buyers | Phase 4 screens are final |
| 2 | Usability test on phones: find, check the total, buy as a guest | 5 | Phase 4 ends |
| 3 | Usability test: 12-line repeat order with one change | 5 wholesale buyers | Phase 6 ends |
| 4 | Embed Ferrum in a sample app, observed | 3 developers | First SDK release |

Recruit people who bought or ordered in the past 30 days. The person who designed a screen does not run its test. Ask permission to record, store notes without names, and delete recordings after 90 days.

Measures: task completion, errors, time to first correct total, and a single ease question after each task.
