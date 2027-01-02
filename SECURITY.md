# Security policy

[Reporting a vulnerability](#reporting-a-vulnerability) · [Supported versions](#supported-versions) · [Trust boundaries](#trust-boundaries)

## Reporting a vulnerability

Use **GitHub Security Advisories → Report a vulnerability** in the Flint repository. Please keep vulnerabilities out of public issues.

1. Identify the affected component, Flint version and operating system.
2. Describe the expected boundary, observed behavior and minimal reproduction steps.
3. Remove private source, credentials, paths and identifying data. Avoid attaching a complete store or raw logs.

We aim to acknowledge reports within 48 hours and coordinate remediation before public disclosure.

## Supported versions

| Version | Status |
| --- | --- |
| `0.1.x-alpha` | Active security maintenance on `main` |

## Trust boundaries

The desktop and CLI share a per-user daemon over local IPC. The daemon checks workspace operations, enforces session permissions and stores provider credentials using OS protection. A model request can send project data to the selected provider. Treat local history, exports and third-party tools as sensitive.

Review the [security guide](docs/SECURITY.md) or [中文安全说明](docs/zh-CN/SECURITY.md) for approval scope, full auto, Git isolation and undo limits. See [storage troubleshooting](docs/FAQ.md) for platform-specific locations.
