# Comic Sol Terms of Use

**Last updated:** 2026-12-30

Comic Sol is an open-source, local-first product published by Alwan Juliawan
(`wenn-id`). The native Rust + Blood distribution provides a CLI, embedded Agent
Skill bundle, local `stdio` MCP server, local Studio gateway, and platform
archives/installers. The source code is licensed under the MIT License
([`LICENSE`](LICENSE)). Third-party native libraries, Rust crates, and bundled
OFL-1.1 fonts carry their respective licenses documented in
[`rust/status/native/NOTICE.md`](rust/status/native/NOTICE.md) and each release
archive's generated `NOTICE.md`.

## Use

You may install, run, modify, and redistribute the software as permitted by the
MIT License and applicable third-party notices. Comic Sol creates editable
plans, prompts, images, pages, PDFs, and QA artifacts locally.

You are responsible for:

- complying with applicable law and the terms of any external agent host or
  image provider you configure;
- having permission to use source text, reference images, names, trademarks,
  and other material you supply;
- reviewing generated content before publication or commercial use;
- protecting credentials and private information;
- verifying copyright, publicity, trademark, safety, and platform compliance
  for each output and distribution channel.

Comic Sol does not grant rights to third-party material and does not warrant
that generated outputs are exclusive, copyrightable, or cleared for commercial
use.

## No hosted service

Comic Sol operates locally with no hosted API, account system, or remote
storage. Agent hosts, image providers, and MCP clients are separate products
governed by their own terms and policies.

## Safe use

Generated work may contain errors or unsafe content. Review it before publication. Follow applicable laws, provider
safety requirements and the rights of people depicted in the work.

## Disclaimer

The software and generated outputs are provided "AS IS" and "AS AVAILABLE",
without warranty of any kind, to the maximum extent permitted by the MIT License
and applicable law.

## Container use

The OCI image runs the native CLI. Files in mounted directories remain on
the host after the container exits. Mount only directories the job needs.

## Contact

GitHub issues are public. Keep credentials, private stories, generated art
and identifying details out of reports.

For support, open an issue at
[github.com/wenn-id/comicsol/issues](https://github.com/wenn-id/comicsol/issues).
Security disclosures follow [`SECURITY.md`](SECURITY.md).
