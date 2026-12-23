# What `lynerrum demo` prints

The attack suite, the load tests and the end-to-end tests all read this. The command writes one JSON object to standard output and nothing else. Every value is invented and different on each run, except names. It refuses to run on a database that already has tenants, so nobody fills a real shop with it.

```jsonc
{
  "version": 1,
  "operator": { "email": "...", "password": "...", "totp_secret": "BASE32" },
  "tenants": [            // two or more; the first is the one that is attacked
    {
      "id": "uuid", "slug": "north", "host": "north.localhost",
      "api_key": "...",           // every permission
      "limited_api_key": "...",   // catalog:read only
      "staff": [                  // the first has every permission
        { "email": "...", "password": "...", "totp_secret": null, "permissions": ["..."] }
      ],
      "customers": [              // two or more, already signed in, with no organisation
        { "email": "...", "cookie": "name=value" }
      ],
      "location_id": "uuid",
      "pincode": "560001", "state_code": "29",     // somewhere that gets deliveries, and offers cash on delivery
      "products": [               // 200 variants or more in total, prices in INR, 100,000 units each
        { "id": "uuid", "slug": "...", "title": "...",
          "variants": [{ "id": "uuid", "sku": "...", "pack_size": 1, "available": 100000,
                         "unit": { "amount": 129900, "currency": "INR" } }] }
      ],
      "scarce_variant": { "id": "uuid", "available": 20 },      // for the flash sale; not in "products"
      "coupon": { "code": "ONCE", "max_uses": 1 },              // active, for any product
      "organisation": {           // active, with a credit limit well above 200 lines
        "id": "uuid",
        "buyer": { "email": "...", "cookie": "name=value" },    // no order limit
        "approver": { "email": "...", "cookie": "name=value" }
      },
      "razorpay": {
        "webhook_secret": "...",
        // An order that waits for a payment. No call to Razorpay is made: the
        // gateway's order id is invented.
        "pending_order": { "number": "...", "token": "...", "payment_id": "...", "gateway_order_id": "order_...", "amount": { "amount": 129900, "currency": "INR" } }
      }
    }
  ]
}
```

The organisation also has an admin, who is not in the output, and one order that was bought on account and paid. That order and the pending one are for a product that is not in the output either, so the numbers above stay true. Missing data is a failure, unless a tool that prints less adds `"minimal": true`.
