# Security policy

Fencel is in the design and prototype stage. No version is supported for
running untrusted workloads. Please report security concerns in the current
source, experiments, builds and proposed designs.

## Report a vulnerability

**Keep details private.** Do not put a vulnerability description, real
exposure sample, logs, screenshots or credentials in public issues, pull
requests, commits or CI artifacts.

1. Check [Security advisories](https://github.com/sunerien/fencel/security/advisories).
   If **Report a vulnerability** is available, use it to contact maintainers.
2. If the button is unavailable, [open a blank issue](https://github.com/sunerien/fencel/issues/new)
   with the title **Request for a private security contact**. Ask only
   how to reach a maintainer privately. Wait for a maintainer to confirm
   the channel before sharing any details. See
   [GitHub's reporting guidance](https://docs.github.com/en/code-security/how-tos/report-and-fix-vulnerabilities/report-privately).
3. In private, include the affected commit or version, platform, expected
   boundary, observed impact and minimal reproduction using synthetic data.
   Omit secrets and identifying details even from private reports.

If a credential may have escaped, revoke it at the issuer immediately.
Stop affected workloads and isolate their network access. Keep affected
workspaces private and preserve only sanitized evidence. Removing a log
or deleting a workspace cannot revoke a leaked key.

## Maintainer response

Acknowledge privately, agree on a contact for updates, assess affected
versions and contain active exposure first. Reproduce in a disposable
environment. Coordinate a private fix, regression test, recovery guidance
and disclosure timing with the reporter. Check shared artifacts and logs
for exposure before publishing a sanitized advisory. Avoid public links
to private evidence.

The [proposed threat model](docs/security-v1.md) defines the review
requirements and release criteria for changes to isolation or credentials.
