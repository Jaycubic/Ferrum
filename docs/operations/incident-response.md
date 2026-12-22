# When something goes wrong

Keep this page on paper too. Fill in the names before you open.

| Role | Who | Telephone |
|---|---|---|
| Decides, and speaks to customers | | |
| Repairs | | |
| Payment provider, emergency line | | |
| Lawyer for data protection | | |

## The first fifteen minutes

1. **Write down the time** and what you see. Go on writing.
2. **Stop the harm**, not the evidence:
   - Wrong prices or orders: suspend the shop in the Console.
   - An intruder: `podman compose stop proxy`. The shops close, and the rest keeps running to be looked at.
3. **Keep the evidence.** Save the logs, make a copy of the database, note the running image. Do not delete, reinstall or restart what an intruder has touched.
4. Tell the person who decides.

## By kind

**A stolen API key or staff account.** Delete the key or switch the account off in the Desk. Then look at the journal for what it did, refunds and exports first.

**A stolen server, or the master key and a copy together.** Treat all personal data as read. Change, in this order: the gateway's keys and webhook secret at the payment provider, all database passwords, API keys, staff passwords. A new master key needs the data to be sealed again; **Lynerrum has no command for that yet**.

**Oversold, or charged twice.** Stop the product. Run the questions in `perf/invariants/` against the database, read-only. Refund first and look for the cause afterwards. Then report it here: this must never happen.

**The database is damaged or gone.** [Restore](backup-and-restore.md). Then compare with the payment provider's list.

**The payment provider is down.** Orders wait in `payment_pending` and their stock comes back when the hold ends. Offer another way to pay, or say so on the home page.

**A hole in Lynerrum.** Report it in private under Security, "Report a vulnerability". Not as an issue.

## Telling people

If personal data may have been read, Indian law (the DPDP Act and its rules) asks you to tell the Data Protection Board and the people concerned without delay, and CERT-In has a deadline counted in hours. Other countries have their own. **Ask your lawyer now what the deadlines are for you**, not on the day. Tell people what happened, what of theirs was read, what you did and what they should do.

## Afterwards

Within a week, write one page: what happened, when it was noticed and by whom, what made it possible, what will change. Name causes and not people. Add a test or an attack that would have caught it.
