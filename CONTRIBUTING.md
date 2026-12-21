# Contributing

Ferrum is at the design stage. The most useful contribution now is an issue that says where the [architecture](docs/specs/2026-12-21-ferrum-architecture.md) or [threat model](docs/security/threat-model.md) is wrong, with a source or an example.

**Code from outside is not being merged yet.** Ferrum plans to offer a commercial licence beside the AGPL, which needs a contributor agreement. Until that is published, please open an issue instead of a pull request.

## Rules for all changes

1. Write the test first and see it fail.
2. Every new table and endpoint is tested with two tenants.
3. Money is whole minor units. No floating point.
4. Never edit a released migration. Add a new one.
5. No secrets, real names or real orders in code, tests, screenshots or issues.
6. Performance claims come with the command, the machine and the raw result.
7. Do not paste code from other projects, whatever their licence, without asking first.

Be kind and specific. Criticise the work, not the person. Maintainers may remove comments that are abusive.
