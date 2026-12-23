# Licensing

This page explains the choices. The licence texts decide.

| Part | Licence | Why |
|---|---|---|
| Engine: everything not listed below | [AGPL-3.0-only](LICENSE) | Anyone may use, change and sell it. Anyone who offers a changed version over a network must offer its source to those users |
| `design/`, `clients/`, `elements/` and `examples/` | [Apache-2.0](LICENSES/Apache-2.0.txt) | These go inside other people's apps, so they carry no copyleft |
| Documentation | AGPL-3.0-only, with the engine | |

## Common questions

**May I run a shop on Lynerrum and keep my changes private?** If other people use your changed version over a network, the AGPL requires you to offer them that version's source. An unchanged copy has no such changes to publish.

**May my closed app call Lynerrum over HTTP or use its elements?** That is the intended use, and the client parts are Apache-2.0 so that it is simple.

**May I compile Lynerrum's crates into my closed Rust program?** Only if you publish that program under the terms of the AGPL.

**Is there a commercial licence?** No. The licences above are the only ones.

## Copyright and contributions

Copyright (C) 2026 Jaycubic and contributors.

Contributors keep the copyright in their work. A contribution is accepted under the licence of the part it changes, and there is no agreement to sign. See [CONTRIBUTING](CONTRIBUTING.md).

The licences cover the code, not the name "Lynerrum" or its future logo.

## Third-party material

Dependencies must have licences compatible with AGPL-3.0: MIT, Apache-2.0, BSD, ISC, Zlib or Unicode. The Anek typeface is under the SIL Open Font License; its licence text is in `web/public/licences/`. No code has been copied from another commerce project.
