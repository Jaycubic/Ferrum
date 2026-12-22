# @ferrum/client

A small typed client for Ferrum. No dependencies. Apache-2.0.

```ts
import { Ferrum, ProblemError, pages } from "@ferrum/client";
import * as staff from "@ferrum/client/staff";

const ferrum = new Ferrum({ baseUrl: "https://shop.example.test", token: process.env.FERRUM_KEY });

const order = await ferrum.send(staff.order(id));

// One user action, one key. Press the button again after a lost connection and
// the same key is sent, so the refund happens once.
const refund = ferrum.action(staff.refund);
await refund(order.id, { amount: order.total, reason: "Damaged", restock: false });

for await (const product of pages(ferrum, staff.products({ state: "active" }))) console.log(product.title);
```

- **Errors.** Every refusal is a `ProblemError` with `code`, `detail` and `requestId`. A lost connection is a `NetworkError`.
- **Retries.** `503` is retried after `Retry-After`, up to three times, always with the same `Idempotency-Key`. Reads are also retried after a lost connection.
- **Shapes.** [`contract.ts`](src/contract.ts) is the source for the server and every client.
