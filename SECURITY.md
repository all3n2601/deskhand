# Security policy

deskhand lets an agent operate a person's desktop, so security reports are taken seriously.

## Reporting a vulnerability

**Do not open a public issue.** Report it privately through GitHub:
[Report a vulnerability](https://github.com/all3n2601/deskhand/security/advisories/new).

Please include what you found, how to reproduce it, the platform and version or commit, and what an attacker gains. A maintainer will acknowledge the report, work on a fix with you in the private advisory, and credit you when it is published, unless you prefer not to be named.

## What counts

The model of what deskhand protects, and what it does not, is in [docs/trust.md](docs/trust.md). Examples of what we want to hear about: a way around policy, approvals, the risky-label gate, the taint guard, budgets or the stop key; a secret (a typed password, a credential) that is read, logged or returned; the audit log being altered without detection; a path or hard-link trick that reaches a protected file; a way for a web page or an app's own text to take over the agent.

Out of scope: problems that need an attacker who already controls the person's account or the machine as the same user, and the limits that [docs/trust.md](docs/trust.md) already states are not a boundary.

## Supported versions

No version has been released yet (every crate is `0.0.1`). Fixes land on `main`. Once releases exist, this page will say which are supported.
