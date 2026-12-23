# Before the first real order

Software can do part of this. The rest needs people, contracts and time: count in weeks. **Do not take real money until every line has a name and a date.**

## Only people can do these

| | Why software cannot | Who | Done |
|---|---|---|---|
| Independent penetration test, and its findings repaired | The attacks in this repository were written by the same side as the defences. They know only what their authors thought of | A security firm | |
| Accountant checks GST: rates, HSN codes, place of supply, invoice numbers, returns | Lynerrum calculates. It does not know your goods or your registration | Accountant | |
| Lawyer checks terms, returns, privacy notice, consumer and e-commerce rules, how long data is kept | The law changes, and depends on what you sell and where | Lawyer | |
| Contract with a payment provider, and its check of your business | The provider needs your documents | Owner | |
| Live gateway keys, entered by you, and one real payment and refund of a small amount | Keys for tests take no money, so tests prove nothing about these | Owner | |
| Domain, mail address, and mail that arrives (SPF, DKIM, DMARC) | Sign-in codes come by mail. In the spam folder, nobody can sign in | Owner | |
| If you offer sign-in with Google: [a client at Google](google-sign-in.md), published, with both return addresses | Google asks the owner of the business | Owner | |
| Grievance officer and support telephone, with somebody who answers | Required in India, and shown on every shop | Owner | |
| Somebody on call, and the [incident page](incident-response.md) filled in | | Owner | |
| Five people who have never seen the shop buy something while you watch | | Owner | |

## On GitHub, once, by the owner

None of this can be set from a file.

- [ ] **Settings, Rules**: protect `main`. Require a pull request, an approval by a code owner, and the checks `ci-ok` and `security-ok`. No force push, no deletion, no exception for administrators.
- [ ] **Settings, Rules**: tags `v*` can be made only by the owner.
- [ ] **Settings, Environments**: make `release` with yourself as required reviewer, and only tags `v*`. **Until this exists, a release is not held back for approval.**
- [ ] **Settings, Advanced Security**: private vulnerability reporting, Dependabot alerts and security updates, secret scanning with **push protection**. Leave the "default setup" of CodeQL off: `security.yml` runs it.
- [ ] **Settings, Actions**: read-only token by default; Actions may not approve pull requests; approval for all outside contributors; require actions to be pinned to a commit.
- [ ] Two-factor sign-in with a security key on every account that can write.
- [ ] After the first week of nightly runs, put real numbers in `perf/baseline.json`.

## On the server

- [ ] [Installed](install.md) from a release whose origin was checked, not from a branch.
- [ ] `LYNERRUM_MASTER_KEY` is in two safe places apart from the backups, and somebody else knows where.
- [ ] Backups leave the server. A [restore on another machine](backup-and-restore.md) worked, and an order could be opened there.
- [ ] Only ports 80 and 443 answer from outside, and SSH only with keys.
- [ ] Security updates of the system install themselves.
- [ ] The disk is encrypted.
- [ ] [Alerts](monitoring.md) reach a telephone. You tried it by stopping `serve`.
- [ ] `lynerrum migrate` ends with "The database is up to date".
- [ ] The test payment method is switched off in every shop.
- [ ] No demo shop: `lynerrum demo` was never run here.

## Last look at the software

- [ ] The newest nightly runs of "Attack a running shop" and "Performance" are green, and **no attack says "not built yet"**.
- [ ] The ZAP report was read, warnings included.
- [ ] Load tests were repeated on this server, for twice the busiest hour you expect.
- [ ] Checkout works on a cheap phone, with a screen reader, and with the keyboard only.
- [ ] The threat model has no open control for a feature that is switched on.
