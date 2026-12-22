# Extensions

An extension is a WebAssembly module of at most 1 MB that adds a rule to one shop. It reads JSON and answers JSON. It only proposes: Ferrum checks every answer.

## Interface

The module exports three things and imports nothing.

| Export | Type | Meaning |
|---|---|---|
| `memory` | memory | At most 4 MB |
| `ferrum_alloc` | `(length: i32) -> i32` | Gives the address of `length` free bytes. Ferrum writes the input there |
| `ferrum_run_v1` | `(address: i32, length: i32) -> i64` | Answers with the address of the output in the upper 32 bits and its length in the lower 32 |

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

There is no clock and no random number, so the same input always gives the same answer.

## When it fails

A failing `discount` or `shipping` extension proposes nothing and the sale goes on. The reason is in `last_error`.

A failing `validate` extension refuses the order. Such rules are often legal ones, such as a limit on a quantity, and an order that should not exist costs more than one placed a minute later. A shop whose rule matters less can set `on_error` to `allow`.

## Write one

[`examples/extensions/buy-more`](../examples/extensions/buy-more) is a complete one in Rust. Upload it with `POST /v1/extensions?name=…&hook=discount`, run it with `POST /v1/extensions/{id}/try`, then switch it on.
