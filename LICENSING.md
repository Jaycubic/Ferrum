# Licensing

This page explains the choices. The licence texts decide.

| Part | Licence | Why |
|---|---|---|
| Engine: everything not listed below | [AGPL-3.0-only](LICENSE) | Anyone may use, change and sell it. Anyone who offers a changed version over a network must offer its source to those users |
| `design/`, and later `clients/` and `elements/` | [Apache-2.0](LICENSES/Apache-2.0.txt) | These go inside other people's apps, so they carry no copyleft |
| Documentation | AGPL-3.0-only, with the engine | |

## Common questions

**May I run a shop on Ferrum and keep my changes private?** If other people use your changed version over a network, the AGPL requires you to offer them that version's source. An unchanged copy has no such changes to publish.

**May my closed app call Ferrum over HTTP or use its elements?** That is the intended use, and the client parts are Apache-2.0 so that it is simple.

**May I compile Ferrum's crates into my closed Rust program?** Not under the AGPL alone. That needs a commercial licence.

**Is a commercial licence available?** Planned, not yet offered.

## Copyright and contributions

Copyright (C) 2026 Jaycubic.

Offering two licences requires one party able to license all the code. So code from others will be accepted only after a contributor agreement is published. See [CONTRIBUTING](CONTRIBUTING.md).

The licences cover the code, not the name "Ferrum" or its future logo.

## Third-party material

Dependencies must have licences compatible with both AGPL-3.0 and commercial distribution: MIT, Apache-2.0, BSD, ISC, Zlib or Unicode. The Anek typeface is under the SIL Open Font License and is not yet included here. No code has been copied from another commerce project.
