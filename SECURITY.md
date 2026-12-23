# Security

**Do not run real orders on Lynerrum yet.** No version has been released or independently tested.

## Reporting a problem

Please do not open a public issue for a vulnerability. Use **Security → Report a vulnerability** in this repository. If that button is missing, open an issue that says only "I need a private security contact", with no details.

Include what an attacker could do, the steps, and the commit you tested. Test only on your own installation and with invented data. `scripts/with-lynerrum.sh` starts one for you.

We aim to answer within 7 days and to agree with you on when to publish. There is no reward programme. We will not take legal action over honest research that keeps to these rules.

## Supported versions

None yet. This table starts with the first release.

## Checking a release

Every file and image of a release is built by GitHub from a tag of this repository, with signed proof:

```sh
gh attestation verify <file> --repo Jaycubic/lynerrum
```

## More

- [Threat model](docs/security/threat-model.md): the design and its known risks
- [What the workflows check](docs/security/ci.md), and what they do not
- [Before the first real order](docs/operations/go-live.md)
