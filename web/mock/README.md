# Mock server

Answers every route of [`contract.ts`](../../clients/ts/src/contract.ts) from memory. Nothing is saved. It is loaded only by `npm run dev` and `npm run mock`, and `scripts/budget.mjs` fails a build that contains it.

| Who | Sign in with |
|---|---|
| Shopper | any address, code `424242`. `asha@example.test` has orders |
| Shop owner, `/desk` | `asha@example.test`, password `lynerrum-demo`, code `123456` |
| Packing staff, few permissions | `packer@example.test`, `lynerrum-demo` |
| Invitation | `/desk/invite/demo` |
| Wholesale admin, `/trade-desk` | `kitchen@sahyadri.example.test`, `424242` |
| Wholesale buyer with a limit | `buyer@sahyadri.example.test`, `424242` |
| Wholesale account on hold | `cafe@lantern.example.test`, `424242` |
| Supplier | `works@castings.example.test`, `424242` |
| Operator's invitation | `/operator/invite/demo` |
| Operator, `/operator` | `operator@example.test`, `lynerrum-demo`, `123456` |

“Continue with Google” never leaves this machine: the mock sends the browser straight back as `asha@example.test`, in the shop and in Desk (Desk then asks for the code `123456`). Any other answer in the return address is refused.

To cause trouble: ship to the name `Price Rise`, `Sold Out` or `No Gateway` (placed, but payment answers only the second time), or to a pincode that starts with `99` or `74` (no delivery) or `7` (no cash on delivery). A refund is done 2.5 seconds after it was asked for, as the worker does it. Two cancelled orders have a refund that the gateway refused, and the bank took back the money of LK-20383. Set `MOCK_DELAY=1500` to see loading states. A wholesale order below ₹25,000 of goods pays freight, and one below ₹10,000 is refused by the contract. `MOCK_FRESH=0` makes every sensitive action ask for the password again; a sign-in counts as fresh for 10 minutes otherwise.

For a panel, `http://localhost:7413` is a listed site, and `mock-host-token-kitchen-1` stands for a token from `POST /v1/host-sessions`. Change the end each time, because a token works once. `works` in place of `kitchen` is a supplier, and `known` is a person whose address has an account, so the panel asks for a code. Browsers keep the panel's cookie only on `localhost` or https.
