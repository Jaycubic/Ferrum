# Extensions

An extension is a WebAssembly module of at most 1 MB that adds a rule to one shop. It reads JSON and answers JSON. It only proposes: Lynerrum checks every answer.

## Interface

The module exports three things and imports nothing.

| Export | Type | Meaning |
|---|---|---|
| `memory` | memory | At most 4 MB |
| `lynerrum_alloc` | `(length: i32) -> i32` | Gives the address of `length` free bytes. Lynerrum writes the input there |
| `lynerrum_run_v1` | `(address: i32, length: i32) -> i64` | Answers with the address of the output in the upper 32 bits and its length in the lower 32 |

A `start` function is not allowed. Each call gets new memory, so nothing is remembered.

## Input

```json
{
  "hook": "discount", "currency": "INR",
  "lines": [{ "variant_id": "…", "sku": "SHIRT-M", "quantity": 2, "unit": 50000, "total": 100000 }],
  "coupon": null, "pincode": "400001", "shipping": 4000
}
```

Amounts are whole minor units. There is no name, email, phone number or street.

## Output

| Hook | Answer | Rules |
|---|---|---|
| `discount` | `{ "discounts": [{ "variant_id": "…", "label": "Buy two", "amount": 5000 }] }` | Above zero. All discounts of a line together never exceed its total. The label is required, up to 80 characters |
| `shipping` | `{ "shipping": { "label": "Members", "amount": 0 } }` or `{ "shipping": null }` | Never above the shop's own cost, because the product page has promised that. The lowest proposal counts |
| `validate` | `{ "refusals": [{ "message": "Two for each order at most." }] }` | An empty list accepts the order. `variant_id` is optional |

If one entry breaks a rule, the whole answer is dropped.

## Limits

| | |
|---|---|
| Work | 20 million units of fuel, roughly one for each instruction |
| Time | 0.5 seconds; one second for all extensions of a hook |
| Nested calls | 500 |
| Output | 64 KB |
| Active at once | 5 for each hook, 20 stored |
| Runs at once | one hook for each shop |
| Uploads | 10 at once, then one every 30 seconds |
| Trials | 10 at once, then one every 6 seconds |

Only the extension's own work counts as its time, not waiting for its turn.

There is no clock and no random number, so the same input always gives the same answer.

## When it fails

A failing `discount` or `shipping` extension proposes nothing and the sale goes on. The reason is in `last_error`.

A failing `validate` extension refuses the order. Such rules are often legal ones, such as a limit on a quantity, and an order that should not exist costs more than one placed a minute later. A shop whose rule matters less can set `on_error` to `allow`.

## When the shop is busy

All shops share a few database connections and threads, so Lynerrum holds no connection while an extension runs, and a shop runs one hook at a time. An extension that needs a few milliseconds never notices. With one that needs half a second, buyers of the same shop get in each other's way, and nobody else's:

- **The cart** waits a moment. Then it shows the shop's prices without the offers of its extensions, with the problem `rules_busy`. A visitor must always see the cart, and a total that falls later harms nobody.
- **The checkout** never goes on without them, because `validate` may forbid the order. After a second it answers 503 `busy`, and the same request can be sent again.
- **A trial** answers 503 `busy` at once.

## Plans

The shop's plan must include the module `extensions`. The plan `own` does and the plan `trial` does not. Without it, uploads, trials and switching on are refused with 403 `not_in_plan`. Extensions that were on before a change of plan stay on until somebody switches them off, because a rule that forbids an order must not vanish.

## Write one

[`examples/extensions/buy-more`](../examples/extensions/buy-more) is a complete one in Rust. Upload it with `POST /v1/extensions?name=…&hook=discount`, run it with `POST /v1/extensions/{id}/try`, then switch it on.
